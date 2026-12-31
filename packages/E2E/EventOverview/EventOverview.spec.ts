import {
  Dialog,
  ElementHandle,
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import {
  boxesInOneFrame,
  firstLineOf,
  FrameBox,
  wordBoxesInOneFrame,
  wordsOf,
} from "../SuiteHelpers/Frames";
import {
  NO_BREAK_SPACE,
  withSpacesShown,
  withUnit,
} from "../SuiteHelpers/NoBreakSpaces";

/*
 * Renders the real Incident, Alert, Scheduled Maintenance, Incident Episode
 * and Alert Episode overview pages against the offline fixture
 * (Fixture/Fixture.js). The layouts, side menus and pages are production
 * components; only the data boundary is synthetic. Every test runs with the
 * browser clock pinned to the fixture's NOW and a network fence that aborts
 * anything leaving the fixture server, and fails on uncaught page errors or
 * on any request the fixture does not model.
 */

// The fixture server's port: EVENT_OVERVIEW_FIXTURE_PORT, as the config and server.js read it.
const PORT: string = process.env["EVENT_OVERVIEW_FIXTURE_PORT"] || "4222";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-14T18:20:00.000Z");

function uuid(prefix: string, suffix: number): string {
  return `${prefix}-0000-4000-8000-${String(suffix).padStart(12, "0")}`;
}

const INCIDENT_ID: string = uuid("20000000", 1042);
const ALERT_ID: string = uuid("30000000", 311);
const SCHEDULED_MAINTENANCE_ID: string = uuid("40000000", 58);
const INCIDENT_EPISODE_ID: string = uuid("50000000", 12);
const ALERT_EPISODE_ID: string = uuid("60000000", 7);
const INCIDENT_RUN_ID: string = uuid("77000000", 1);
const ALERT_RUN_ID: string = uuid("77000000", 2);
const FIX_TASK_ID: string = uuid("82000000", 1);
const RESOLVED_INCIDENT_STATE_ID: string = uuid("21000000", 3);
const ACKNOWLEDGED_ALERT_STATE_ID: string = uuid("31000000", 2);
const RESOLVED_ALERT_STATE_ID: string = uuid("31000000", 3);

const DASHBOARD: string = `/dashboard/${PROJECT_ID}`;

// The Retry confirmation of the incident-created notification (SubscriberNotificationResendCopy).
const INCIDENT_CREATED_RETRY_DESCRIPTION: string =
  "Retry sends it only to the subscribers who were not sent it yet, including those of the status pages added to this incident since. Nobody who already got it is sent it twice.";
const INCIDENT_PATH: string = `${DASHBOARD}/incidents/${INCIDENT_ID}`;
const ALERT_PATH: string = `${DASHBOARD}/alerts/${ALERT_ID}`;
const SCHEDULED_MAINTENANCE_PATH: string = `${DASHBOARD}/scheduled-maintenance-events/${SCHEDULED_MAINTENANCE_ID}`;
const INCIDENT_EPISODE_PATH: string = `${DASHBOARD}/incidents/episodes/${INCIDENT_EPISODE_ID}`;
const ALERT_EPISODE_PATH: string = `${DASHBOARD}/alerts/episodes/${ALERT_EPISODE_ID}`;

function incidentPath(number: number): string {
  return `${DASHBOARD}/incidents/${uuid("20000000", number)}`;
}

function alertPath(number: number): string {
  return `${DASHBOARD}/alerts/${uuid("30000000", number)}`;
}

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/event-overview-ui",
);

const INCIDENT_TLDR: string =
  "checkout-api restarted at 17:52 with its database pool cut from 40 to 10 connections, so checkout requests queued and p95 latency passed 2s — the same pool exhaustion as #1017, #1029 and #1036.";
// The header summary's text colours: text-gray-900, and text-gray-600 once rejected.
const SUMMARY_COLOR: string = "rgb(17, 24, 39)";
const REJECTED_SUMMARY_COLOR: string = "rgb(75, 85, 99)";

// ?tldr=long: a TL;DR at the server's 320-character cap.
const INCIDENT_LONG_TLDR: string =
  "checkout-api release 2026.09.14-2 restarted at 17:52:04 with DB_POOL_MAX=10 instead of 40, so requests waited up to 2s in pg.pool.connect for an orders-db connection and p95 latency rose from ~310 ms to 2.35 s (db.client.connections.usage pinned at 10/10). Rolling back to 2026.09.14-1 cleared it, as in #1017 and #1029.";
const ALERT_TLDR: string =
  "A 17:35 config reload cut the ledger client timeout from 5s to 1s, so slow ledger writes fail and payment webhooks return 502 — the same cause as alert #298.";

/*
 * The code-fix action on a completed investigation, which the AI card's
 * Remediation step offers (block 43); the docs name it too.
 */
const OPEN_FIX_PR: string = "Open fix pull request";

/*
 * A finished investigation folds to its summary on the AI card (block 43):
 * the toggle that opens the whole report, its working and the verdict.
 */
const SHOW_FULL_REPORT: string = "Show full report";

// The investigation's guarantee, shown whether or not its details are open.
const READ_ONLY: string = "Read-only — nothing in your systems was changed";

/*
 * The line that closes a published report. It only renders beside a report,
 * so the pages use it to know the AI card has finished loading.
 */
const REPORT_CAVEAT: string = "AI-generated first pass — verify before acting.";

// The rating row's question, which also names its two-answer group.
const VERDICT_QUESTION: string = "Was this analysis correct?";

/*
 * "Declare Incident" in an alert's header, after the state actions
 * (Components/Alert/DeclareIncidentFromAlert.ts). It opens the create-incident
 * page prefilled from the alert.
 */
const DECLARE_INCIDENT: string = "Declare Incident";
const DECLARE_INCIDENT_BUTTON_ID: string = "alert-declare-incident-btn";
const DECLARE_INCIDENT_FROM_ALERT_PATH: string = `${DASHBOARD}/incidents/create?alertIds=${ALERT_ID}`;
// Its disabled reason for someone who may not create incidents (PermissionGate).
const DECLARE_INCIDENT_DENIED: string =
  "You do not have permission to create this Incident. You need this permission: Create Incident.";

interface RecordedApiRequest {
  method: string;
  url: string;
  body: Record<string, unknown>;
}

interface RecordedModelRequest {
  modelName: string;
  id?: string;
  query?: Record<string, unknown>;
  select?: Record<string, unknown>;
  sort?: Record<string, unknown>;
  skip?: number;
  limit?: number;
  analytics?: boolean;
}

interface RecordedWrite {
  modelName: string;
  id?: string;
  data?: Record<string, unknown>;
  miscDataProps?: Record<string, unknown>;
}

interface UnhandledRequest {
  kind: string;
  modelName?: string;
  method?: string;
  url?: string;
}

interface FixtureState {
  now: string;
  scenario: Record<string, unknown>;
  getItemRequests: Array<RecordedModelRequest>;
  listRequests: Array<RecordedModelRequest>;
  countRequests: Array<RecordedModelRequest>;
  apiRequests: Array<RecordedApiRequest>;
  updates: Array<RecordedWrite>;
  creates: Array<RecordedWrite>;
  deletes: Array<RecordedWrite>;
  unhandled: Array<UnhandledRequest>;
}

interface FixtureApiResult {
  status: number;
  data?: Record<string, unknown>;
  message?: string;
}

interface LabelledValue {
  label: string;
  value: string;
}

// One state of the header's strip (EventStateTrack), as it reads.
interface StripState {
  name: string;
  standing: "reached" | "current" | "upcoming" | "skipped";
  // When the record came into it, and who or what moved it there.
  time?: string;
  mover?: string;
  // How long after the start, after the first page, after the impact.
  notes?: ReadonlyArray<string>;
}

interface EventPage {
  // Screenshot name and test title.
  name: string;
  path: string;
  // The ModelPage <h1>: "<noun> - <title>".
  pageTitle: string;
  title: string;
  identifier: string;
  // Heading of the page's activity feed card.
  feed: string;
  /*
   * Text that only appears once every asynchronously loaded card on the page
   * has its data, so assertions and screenshots never catch a loader.
   */
  readyTexts: ReadonlyArray<string>;
  // The header's top row: how severe it is, and for how long.
  severity?: string;
  duration: string;
  // The strip under it: the record's way through the project's states.
  states: ReadonlyArray<StripState>;
  facts: ReadonlyArray<LabelledValue>;
  // Right-hand column cards, top to bottom.
  rightColumn: ReadonlyArray<string>;
  detailsCard: string;
  // Field labels of the details card, in order.
  detailLabels: ReadonlyArray<string>;
  // The record's own ID, on the small line the details card ends with.
  recordId: string;
  /*
   * When the record was created, on that same line after the ID. Every
   * record's line says it, whether or not its card declares the time
   * (#10290): an incident's too, though when it was declared, and by whom,
   * stands under the first state of the header's strip.
   */
  recordCreated: string;
  // Who created it, on the line before when, where the record names them.
  recordCreatedBy?: string | undefined;
  /*
   * The What happened card that opens the left column: the record's
   * description, and its root cause or null for none yet. Left out on a page
   * without the card (scheduled maintenance).
   */
  whatHappened?: { description: string; rootCause: string | null } | undefined;
}

const INCIDENT_PAGE: EventPage = {
  name: "incident-overview",
  path: INCIDENT_PATH,
  // Its number first, then its title (Utils/Project/RecordNumber).
  pageTitle: "#1042 Checkout API p95 latency above 2s",
  title: "Checkout API p95 latency above 2s",
  identifier: "#1042",
  feed: "Incident Feed",
  readyTexts: [
    "Rolling checkout-api back to 2026.09.14-1",
    "Communications Lead",
    "eu-west-1 probe",
    "4 resources",
    // The Measurements card, which reads its own rows.
    "Time to postmortem",
  ],
  severity: "SEV-2",
  duration: `Lasted ${withUnit(11, "minutes")}`,
  /*
   * When it was declared, how long after the impact began and by which
   * probe, then who answered it and who resolved it, each with when and how
   * long after the start.
   */
  states: [
    {
      name: "Created",
      standing: "reached",
      time: "Sep 14, 6:01 PM UTC",
      mover: "eu-west-1 probe",
      notes: [`${withUnit(3, "minutes")} after impact began`],
    },
    {
      name: "Acknowledged",
      standing: "reached",
      time: "6:04 PM",
      mover: "Sam Rivera",
      notes: [`${withUnit(3, "minutes")} after it was declared`],
    },
    {
      name: "Resolved",
      standing: "current",
      time: "6:12 PM",
      mover: "Maya Chen",
      notes: [`${withUnit(11, "minutes")} after it was declared`],
    },
  ],
  /*
   * Who is on it: the Incident Commander (the roles card's primary role)
   * and the owners, teams first. What it touched is Affected Resources, at
   * the top of the column beside it.
   */
  facts: [
    { label: "Incident Commander", value: "Maya Chen" },
    { label: "Owners", value: "Checkout SRE, Sam Rivera" },
  ],
  // What it touched leads the column, then who was told about it (#7075).
  rightColumn: [
    "Affected Resources",
    "Who Was Told",
    "Incident Details",
    "Measurements",
    "Incident Roles",
  ],
  detailsCard: "Incident Details",
  detailLabels: [
    "On-Call Policies",
    "Subscriber Notification Status",
    // The status pages the incident is limited to, read only.
    "Status Page Scope",
    "Labels",
    "Incident Number",
  ],
  recordId: INCIDENT_ID,
  recordCreated: "Sep 14, 2026, 6:01 PM UTC",
  whatHappened: {
    description:
      "The API monitor for POST /api/checkout reported p95 latency of 2.4s for 3 consecutive checks from the eu-west-1 probe.",
    rootCause:
      "checkout-api 2026.09.14-2 started with DB_POOL_MAX=10 (was 40). Rolled back at 18:10.",
  },
};

const ALERT_PAGE: EventPage = {
  name: "alert-overview",
  path: ALERT_PATH,
  pageTitle: "#311 Payment webhook 5xx rate above 5%",
  title: "Payment webhook 5xx rate above 5%",
  identifier: "#311",
  feed: "Alert Feed",
  readyTexts: [
    "Alert #311 Created:",
    "Payments on-call",
    /*
     * Affected Resources: the monitor that raised the alert, first, and its
     * one service.
     */
    "2 resources",
    // The Measurements card, which reads its own rows.
    "Time to resolve",
  ],
  severity: "High",
  duration: `Lasted ${withUnit(9, "minutes")}`,
  states: [
    {
      name: "Created",
      standing: "reached",
      time: "Sep 14, 6:06 PM UTC",
      mover: "eu-west-1 probe",
    },
    {
      name: "Acknowledged",
      standing: "reached",
      time: "6:08 PM",
      mover: "Alex Kim",
      notes: [`${withUnit(2, "minutes")} after it was created`],
    },
    {
      name: "Resolved",
      standing: "current",
      time: "6:15 PM",
      mover: "Alex Kim",
      notes: [`${withUnit(9, "minutes")} after it was created`],
    },
  ],
  // An alert has no roles: its owners lead.
  facts: [
    { label: "Owners", value: "Payments" },
    { label: "Episode", value: "Payment webhook failures — Sep 14" },
  ],
  rightColumn: [
    "Affected Resources",
    "Who Was Told",
    "Alert Details",
    "Measurements",
  ],
  detailsCard: "Alert Details",
  // Its monitor is in Affected Resources, its episode in the header.
  detailLabels: ["On-Call Policies", "Labels", "Alert Number"],
  recordId: ALERT_ID,
  recordCreated: "Sep 14, 2026, 6:06 PM UTC",
  whatHappened: {
    description:
      "payments-webhooks returned 5xx for 7.8% of payment provider callbacks over the last 5 minutes.",
    rootCause: null,
  },
};

const SCHEDULED_MAINTENANCE_PAGE: EventPage = {
  name: "scheduled-maintenance-overview",
  path: SCHEDULED_MAINTENANCE_PATH,
  pageTitle: "#58 Primary database failover drill",
  title: "Primary database failover drill",
  identifier: "#58",
  feed: "Scheduled Maintenance Feed",
  readyTexts: [
    "Subscribers notified",
    "Acme Internal Status",
    "4 resources",
    "Mark as Ongoing",
    // The Measurements card, which reads its own rows.
    "Maintenance duration",
  ],
  duration: `Starts in ${withUnit(2, "hours")}`,
  // Who scheduled it, and when; what lies ahead of it says its name only.
  states: [
    {
      name: "Scheduled",
      standing: "current",
      time: "Sep 10, 9:00 AM UTC",
      mover: "Jordan Patel",
    },
    { name: "Ongoing", standing: "upcoming" },
    { name: "Ended", standing: "upcoming" },
    { name: "Completed", standing: "upcoming" },
  ],
  /*
   * When it is planned for, who owns it (teams first) and where it shows -
   * each status page a link.
   */
  facts: [
    {
      label: "Maintenance window",
      value: `Sep 14, 8:20 PM – 9:20 PM UTC ${withUnit(1, "hour")}`,
    },
    { label: "Owners", value: "Database Reliability, Jordan Patel" },
    {
      label: "Status pages",
      value: "Acme Commerce Status, Acme Internal Status",
    },
  ],
  rightColumn: ["Maintenance Details", "Measurements", "Affected Resources"],
  detailsCard: "Maintenance Details",
  detailLabels: [
    "Starts At",
    "Ends At",
    "Shown on Status Pages",
    "Subscriber Reminders",
    "Subscriber Notifications",
    "Labels",
    "Scheduled Maintenance Number",
  ],
  recordId: SCHEDULED_MAINTENANCE_ID,
  recordCreated: "Sep 10, 2026, 9:00 AM UTC",
  recordCreatedBy: "Jordan Patel",
};

const INCIDENT_EPISODE_PAGE: EventPage = {
  name: "incident-episode-overview",
  path: INCIDENT_EPISODE_PATH,
  pageTitle: "#12 Checkout degradation — Sep 14",
  title: "Checkout degradation — Sep 14",
  identifier: "#12",
  feed: "Episode Feed",
  readyTexts: [
    "was added to this episode",
    "Incident Commander",
    "Incident Count",
    "Checkout synthetic check failing in eu-west-1",
  ],
  severity: "SEV-2",
  duration: `Lasted ${withUnit(18, "minutes")}`,
  states: [
    // A grouping rule opened it: nobody to name.
    {
      name: "Created",
      standing: "reached",
      time: "Sep 14, 5:56 PM UTC",
      mover: "Automatically",
    },
    {
      name: "Acknowledged",
      standing: "reached",
      time: "6:04 PM",
      mover: "Sam Rivera",
      notes: [`${withUnit(8, "minutes")} after it was declared`],
    },
    {
      name: "Resolved",
      standing: "current",
      time: "6:14 PM",
      mover: "Maya Chen",
      notes: [`${withUnit(18, "minutes")} after it was declared`],
    },
  ],
  facts: [
    { label: "Incident Commander", value: "Maya Chen" },
    { label: "Owners", value: "Checkout SRE, Sam Rivera" },
    { label: "Grouping", value: "Checkout incidents within 30 minutes" },
    { label: "Last incident added", value: `${withUnit(19, "minutes")} ago` },
  ],
  rightColumn: ["Episode Details", "Episode Roles"],
  detailsCard: "Episode Details",
  detailLabels: [
    "Episode Number",
    "Incident Count",
    "Grouping Rule",
    "On-Call Policies",
    "Labels",
  ],
  recordId: INCIDENT_EPISODE_ID,
  recordCreated: "Sep 14, 2026, 5:56 PM UTC",
  whatHappened: {
    description:
      "Grouped automatically: four checkout incidents opened within 30 minutes of each other.",
    rootCause: null,
  },
};

const ALERT_EPISODE_PAGE: EventPage = {
  name: "alert-episode-overview",
  path: ALERT_EPISODE_PATH,
  pageTitle: "#7 Payment webhook failures — Sep 14",
  title: "Payment webhook failures — Sep 14",
  identifier: "#7",
  feed: "Episode Feed",
  readyTexts: [
    "was added to this episode",
    "Payments webhook alerts",
    "Alert Count",
    "Refund callback queue backlog above 500",
  ],
  severity: "High",
  duration: `Lasted ${withUnit(36, "minutes")}`,
  states: [
    {
      name: "Created",
      standing: "reached",
      time: "Sep 14, 5:40 PM UTC",
      mover: "Automatically",
    },
    {
      name: "Acknowledged",
      standing: "reached",
      time: "5:55 PM",
      mover: "Alex Kim",
      notes: [`${withUnit(15, "minutes")} after it was created`],
    },
    {
      name: "Resolved",
      standing: "current",
      time: "6:16 PM",
      mover: "Alex Kim",
      notes: [`${withUnit(36, "minutes")} after it was created`],
    },
  ],
  facts: [
    { label: "Owners", value: "Payments" },
    { label: "Grouping", value: "Payments webhook alerts" },
    { label: "Last alert added", value: `${withUnit(14, "minutes")} ago` },
  ],
  rightColumn: ["Episode Details"],
  detailsCard: "Episode Details",
  detailLabels: [
    "Episode Number",
    "Alert Count",
    "Grouping Rule",
    "On-Call Policies",
    "Labels",
  ],
  recordId: ALERT_EPISODE_ID,
  recordCreated: "Sep 14, 2026, 5:40 PM UTC",
  whatHappened: {
    description:
      "Grouped automatically: payment webhook alerts from the same monitor group.",
    rootCause: null,
  },
};

const EVENT_PAGES: ReadonlyArray<EventPage> = [
  INCIDENT_PAGE,
  ALERT_PAGE,
  SCHEDULED_MAINTENANCE_PAGE,
  INCIDENT_EPISODE_PAGE,
  ALERT_EPISODE_PAGE,
];

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture server.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());
    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }
    await route.abort();
  });

  // Every fixture date is relative to NOW; timers keep running.
  await page.clock.setFixedTime(NOW);
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);

  const hasFixture: boolean = await page
    .evaluate((): boolean => {
      return Boolean(
        (window as unknown as { __eventOverviewFixture?: unknown })
          .__eventOverviewFixture,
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

type OverviewTabSlug = "overview-timeline" | "telemetry-ai" | "runbooks";

type OverviewTabName = "Overview & Timeline" | "Telemetry & AI" | "Runbooks";

const HAS_TAB_QUERY: RegExp = /(?:^|&)tab=/;

function withTabQuery(query: string, tab: OverviewTabSlug): string {
  if (HAS_TAB_QUERY.test(query)) {
    return query;
  }
  return query ? `${query}&tab=${tab}` : `tab=${tab}`;
}

async function selectOverviewTab(
  page: Page,
  tabName: OverviewTabName,
): Promise<void> {
  const tab: Locator = page.getByRole("tab", {
    name: tabName,
    exact: true,
  });
  if ((await tab.count()) === 0) {
    return;
  }
  if ((await tab.getAttribute("aria-selected")) !== "true") {
    await tab.click();
    await expect(tab).toHaveAttribute("aria-selected", "true");
  }
}

async function open(
  page: Page,
  pagePath: string,
  query: string = "",
): Promise<void> {
  await page.goto(`${pagePath}${query ? `?${query}` : ""}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
}

async function openOnTab(
  page: Page,
  pagePath: string,
  tab: OverviewTabSlug,
  query: string = "",
): Promise<void> {
  await open(page, pagePath, withTabQuery(query, tab));
}

async function expectPageReady(
  page: Page,
  eventPage: EventPage,
  readyTexts: ReadonlyArray<string> = eventPage.readyTexts,
): Promise<void> {
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(
    eventPage.pageTitle,
    { timeout: 30000 },
  );
  for (const text of readyTexts) {
    /*
     * The report's closing line is under the fold on Telemetry & AI: a page
     * that waits for it opens the tab and reads the whole report.
     */
    if (text === REPORT_CAVEAT) {
      await showFullReport(page);
    }
    await expect(page.getByText(text).first()).toBeVisible({ timeout: 30000 });
  }
  /*
   * A page that leads with What happened also names its owners in the
   * header, read on their own: wait for both, so nothing moves after.
   */
  if (eventPage.whatHappened) {
    await expect(hero(page).getByTestId("event-owners")).toBeVisible({
      timeout: 30000,
    });
    await expectWhatHappenedSettled(page);
  }
}

/*
 * What happened leads the left column of an incident, alert or episode, and
 * the markdown viewer that draws its text loads on its own: every card under
 * it moves down when the viewer lands. Anything that measures the page waits
 * for it when Overview & Timeline is active.
 */
async function expectWhatHappenedSettled(page: Page): Promise<void> {
  /*
   * On tabbed Incident/Alert pages, What happened lives on the first tab
   * (Overview & Timeline — translated in non-English locales). Only wait
   * when that first tab is active (or on non-tabbed pages).
   */
  const firstTab: Locator = page.getByRole("tab").first();
  if (
    (await firstTab.count()) > 0 &&
    (await firstTab.getAttribute("aria-selected")) === "false"
  ) {
    return;
  }
  const whatHappened: Locator = page.getByTestId("what-happened");
  await expect(whatHappened).toBeVisible({ timeout: 30000 });
  await expect(whatHappened.getByRole("status")).toHaveCount(0, {
    timeout: 30000,
  });
}

async function openReady(
  page: Page,
  eventPage: EventPage,
  query: string = "",
  readyTexts: ReadonlyArray<string> = eventPage.readyTexts,
): Promise<void> {
  await open(page, eventPage.path, query);
  await expectPageReady(page, eventPage, readyTexts);
}

async function openAiReady(
  page: Page,
  eventPage: EventPage,
  query: string = "",
  readyTexts: ReadonlyArray<string> = [REPORT_CAVEAT],
): Promise<void> {
  await open(page, eventPage.path, withTabQuery(query, "telemetry-ai"));
  await expectPageReady(page, eventPage, readyTexts);
}

async function fixture(page: Page): Promise<FixtureState> {
  return page.evaluate((): FixtureState => {
    return JSON.parse(
      JSON.stringify(
        (window as unknown as { __eventOverviewFixture: FixtureState })
          .__eventOverviewFixture,
      ),
    ) as FixtureState;
  });
}

async function apiRequestsTo(
  page: Page,
  route: string,
): Promise<Array<RecordedApiRequest>> {
  return (await fixture(page)).apiRequests.filter(
    (request: RecordedApiRequest): boolean => {
      return request.url.endsWith(route);
    },
  );
}

async function evidenceRequestsFor(
  page: Page,
  citationId: string,
): Promise<Array<RecordedApiRequest>> {
  return (await apiRequestsTo(page, "/ai-investigation/evidence")).filter(
    (request: RecordedApiRequest): boolean => {
      return request.body["citationId"] === citationId;
    },
  );
}

async function callFixtureApi(
  page: Page,
  method: string,
  route: string,
  body: Record<string, unknown>,
): Promise<FixtureApiResult> {
  return page.evaluate(
    async ({
      method,
      route,
      body,
    }: {
      method: string;
      route: string;
      body: Record<string, unknown>;
    }): Promise<FixtureApiResult> => {
      return (
        window as unknown as {
          __eventOverviewFixture: {
            callApi: (
              method: string,
              route: string,
              body: Record<string, unknown>,
            ) => Promise<FixtureApiResult>;
          };
        }
      ).__eventOverviewFixture.callApi(method, route, body);
    },
    { method, route, body },
  );
}

async function screenshot(
  page: Page,
  name: string,
  options: { fullPage?: boolean } = {},
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: options.fullPage !== false,
    animations: "disabled",
  });
}

async function screenshotElement(
  locator: Locator,
  name: string,
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await locator.scrollIntoViewIfNeeded();
  await locator.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    animations: "disabled",
  });
}

// Screenshot of the page area from the top of `from` to the bottom of `to`.
async function screenshotBetween(
  page: Page,
  from: Locator,
  to: Locator,
  name: string,
  padding: number = 12,
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await from.scrollIntoViewIfNeeded();
  const [top, bottom] = (await documentBoxes(page, [from, to])) as [Box, Box];
  const x: number = Math.max(0, Math.min(top.x, bottom.x) - padding);
  const right: number = Math.max(top.x + top.width, bottom.x + bottom.width);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
    clip: {
      x,
      y: Math.max(0, top.y - padding),
      width: right - x + padding,
      height: bottom.y + bottom.height - top.y + 2 * padding,
    },
  });
}

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

// A bounding box in document coordinates (independent of scroll).
async function documentBox(locator: Locator): Promise<Box> {
  return locator.evaluate((element: Element): Box => {
    const rect: DOMRect = element.getBoundingClientRect();
    return {
      x: rect.left + window.scrollX,
      y: rect.top + window.scrollY,
      width: rect.width,
      height: rect.height,
    };
  });
}

/*
 * The document boxes of several elements, read in one frame
 * (boxesInOneFrame), for checks of where they sit against each other.
 * documentBox() is a round trip of its own, and a card still filling in
 * above them moves them all between two of those: on a busy runner the AI
 * card draws its investigation after its conversation has loaded, and the
 * composer below moves down by hundreds of pixels while its parts are read
 * one by one. The page's own box (<html>) is read in the same frame: it sits
 * at minus the scroll, so each box less it is where that box is in the
 * document, as documentBox() says.
 */
async function documentBoxes(
  page: Page,
  locators: Array<Locator>,
): Promise<Array<Box>> {
  const [pageBox, ...boxes] = (await boxesInOneFrame([
    page.locator("html"),
    ...locators,
  ])) as [FrameBox, ...Array<FrameBox>];

  return boxes.map((box: FrameBox): Box => {
    return {
      x: box.x - pageBox.x,
      y: box.y - pageBox.y,
      width: box.width,
      height: box.height,
    };
  });
}

async function expectAbove(
  upper: Locator,
  lower: Locator,
  message: string,
): Promise<void> {
  const [upperBox, lowerBox] = (await documentBoxes(upper.page(), [
    upper,
    lower,
  ])) as [Box, Box];
  expect(upperBox.y + upperBox.height, message).toBeLessThanOrEqual(
    lowerBox.y + 1,
  );
}

/*
 * Where a card header keeps what the card offers (Edit, Create, the ⋯ menu,
 * a status pill): at the header's right edge, and under the title only when
 * it does not fit beside it - never at the left, never centred. "Why are
 * edit buttons not on the right?" And the description stays right under the
 * title ("There's a lot of gap between the title of the card and the
 * description of the card"): beside the title the actions come before it,
 * which runs under both; on a line of their own they follow it.
 */
async function expectHeaderActionsOnTheRight(
  cardLocator: Locator,
  label: string,
  options?: { onTitleLine?: boolean | undefined } | undefined,
): Promise<void> {
  const header: Locator = cardLocator.getByTestId("card-header").first();
  const description: Locator = header.getByTestId("card-description");
  const hasDescription: boolean =
    (await description.count()) > 0 && (await description.isVisible());
  // The description too, when there is one: it is held to the title below.
  const [title, actions, headerBox, descriptionBox] = (await documentBoxes(
    header.page(),
    [
      header.getByTestId("card-details-heading"),
      header.getByTestId("card-header-actions"),
      header,
      ...(hasDescription ? [description] : []),
    ],
  )) as [Box, Box, Box, Box | undefined];
  const isOnTitleLine: boolean =
    actions.y < title.y + title.height && actions.y + actions.height > title.y;

  expect(
    Math.abs(headerBox.x + headerBox.width - (actions.x + actions.width)),
    `${label} ends at the header's right edge`,
  ).toBeLessThanOrEqual(1);

  if (isOnTitleLine) {
    expect(actions.x, `${label} sits right of the title`).toBeGreaterThan(
      title.x + 1,
    );
  } else {
    expect(
      actions.y,
      `${label} is under the title when it is not beside it`,
    ).toBeGreaterThanOrEqual(title.y + title.height - 1);
  }

  if (options?.onTitleLine !== undefined) {
    expect(isOnTitleLine, `${label} on the title's line`).toBe(
      options.onTitleLine,
    );
  }

  /*
   * The description stays right under the title: beside the title the
   * actions come before it (it runs under both, or beside them in the
   * default header); on a line of their own they follow it.
   */
  if (descriptionBox) {
    if (isOnTitleLine) {
      expect(actions.y, `${label} is not under the description`).toBeLessThan(
        descriptionBox.y + 1,
      );
    } else {
      expect(
        descriptionBox.y - (title.y + title.height),
        `${label}'s description right under the title`,
      ).toBeLessThanOrEqual(7);
      expect(
        actions.y,
        `${label} follows the description on a line of its own`,
      ).toBeGreaterThanOrEqual(descriptionBox.y + descriptionBox.height - 1);
    }
  }
}

function sideMenu(page: Page): Locator {
  return page
    .locator("[data-testid='side-menu'][aria-label='Pages in this section']")
    .first();
}

function card(page: Page, heading: string | RegExp): Locator {
  return page.getByTestId("card").filter({
    has: page.getByRole("heading", {
      level: 2,
      name: heading,
      exact: typeof heading === "string",
    }),
  });
}

// The one AI card: its two steps, Investigation and Remediation (block 43).
function investigationCard(page: Page): Locator {
  return card(page, "OneUptime AI");
}

function investigationStep(page: Page): Locator {
  return page.getByTestId("ai-card-step-investigation");
}

function remediationStep(page: Page): Locator {
  return page.getByTestId("ai-card-step-remediation");
}

// Each step of the AI card: its section, its title and its pill's name.
interface AiCardStepNames {
  testId: string;
  title: string;
  pill: string;
}

const STEP_TITLES_AND_PILLS: ReadonlyArray<AiCardStepNames> = [
  {
    testId: "ai-card-step-investigation",
    title: "Investigation",
    pill: "Investigation status",
  },
  {
    testId: "ai-card-step-remediation",
    title: "Remediation",
    pill: "Remediation status",
  },
];

/*
 * A step's status pill (InvestigationStatusBadge), by its test id: its name
 * - "Investigation status" - is words a screen reader hears first, hidden
 * on screen, never an aria-label a plain div cannot carry. stepPillWords is
 * what everyone reads on it.
 */
type AiCardStepKey = "investigation" | "remediation";

function stepPill(scope: Page | Locator, step: AiCardStepKey): Locator {
  return scope.getByTestId(`ai-card-step-${step}-pill`);
}

function stepPillWords(scope: Page | Locator, step: AiCardStepKey): Locator {
  return stepPill(scope, step).getByTestId("status-badge-words");
}

function stepTitle(page: Page, step: AiCardStepNames): Locator {
  return page
    .getByTestId(step.testId)
    .getByRole("heading", { level: 3, name: step.title, exact: true });
}

function reportToggle(page: Page): Locator {
  return page.getByTestId("investigation-report-toggle");
}

// A finished investigation folded to its answer: the TL;DR, or its Summary.
function foldedReportSummary(page: Page): Locator {
  return investigationStep(page).getByTestId("investigation-report-summary");
}

/*
 * Under the folded answer, who and what it hurts in the short numbers its
 * run recorded (InvestigationFoldedImpact): none when it recorded none.
 */
function foldedImpact(page: Page): Locator {
  return investigationStep(page).getByTestId("investigation-folded-impact");
}

/*
 * Opens a finished investigation's folded report: its sections, its working
 * and the verdict. A no-op once it is open.
 */
async function showFullReport(page: Page): Promise<void> {
  await selectOverviewTab(page, "Telemetry & AI");
  const toggle: Locator = reportToggle(page);
  await expect(toggle).toBeVisible({ timeout: 30000 });
  if ((await toggle.getAttribute("aria-expanded")) !== "true") {
    await toggle.click();
  }
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
}

// The card that opens an incident's, alert's or episode's left column.
function whatHappenedCard(page: Page): Locator {
  return card(page, "What happened");
}

/*
 * The header: every incident, alert, episode and maintenance event draws one
 * (EventStatusPanel). A record with nothing left to do has no actions group,
 * so the header is found by its own name, not through its buttons.
 */
function hero(page: Page): Locator {
  return page.getByTestId("event-header");
}

// How severe it is, whether it is private, and how long it has gone on.
function heroChips(page: Page): Locator {
  return hero(page).getByTestId("event-header-chips");
}

// The state a record is in, as its strip of states names it.
function currentState(page: Page): Locator {
  return hero(page)
    .getByTestId("event-state-track")
    .locator("[aria-current='step']")
    .getByTestId("event-state-track-name");
}

/*
 * The hero's action row: the state buttons - the main one joined to the
 * chevron of the other states, "Change State", where there are any - then
 * the other actions.
 */
function heroActions(page: Page): Locator {
  return page.getByRole("group", { name: "Event actions" });
}

function summarySection(page: Page): Locator {
  return page.getByRole("region", {
    name: "Investigation summary",
    exact: true,
  });
}

function reportSection(page: Page): Locator {
  return page.getByRole("region", {
    name: "Investigation report",
    exact: true,
  });
}

/*
 * The one section under the report that holds what the run did: the queries
 * it ran, the steps it took and what it cost. It starts collapsed.
 */
function investigationDetails(page: Page): Locator {
  return page.getByTestId("investigation-details");
}

function detailsToggle(page: Page): Locator {
  return page.getByTestId("investigation-details-toggle");
}

type DetailsTabName = "Evidence" | "Activity";

/*
 * A tab of the details (or its panel, which the tab names) by the start of
 * its name: every tab name ends with its count. Phones draw a shorter
 * "Evidence" label, but the name stays "Evidence checked".
 */
function detailsTab(page: Page, name: DetailsTabName): Locator {
  return investigationDetails(page).getByRole("tab", {
    name: new RegExp(`^${name}\\b`),
    includeHidden: true,
  });
}

function detailsPanel(page: Page, name: DetailsTabName): Locator {
  return investigationDetails(page).getByRole("tabpanel", {
    name: new RegExp(`^${name}\\b`),
    includeHidden: true,
  });
}

// Hidden lists count too: the details body stays mounted while collapsed.
function namedList(scope: Page | Locator, name: string): Locator {
  return scope.getByRole("list", { name, exact: true, includeHidden: true });
}

function evidenceList(page: Page): Locator {
  return namedList(page, "Evidence checked");
}

function evidenceRow(page: Page, citationId: string): Locator {
  return evidenceList(page).locator(`li[data-citation-id="${citationId}"]`);
}

function evidenceToggle(row: Locator): Locator {
  return row.locator(":scope > button");
}

function evidenceDetails(row: Locator): Locator {
  return row.locator(":scope > [role='region']");
}

/*
 * An incident/alert reference link in the report prose, by its visible text
 * ("#1017"). Its accessible name is the longer title.
 */
function referenceLink(scope: Locator, text: string): Locator {
  return scope.locator("a[href]").filter({ hasText: new RegExp(`^${text}$`) });
}

function citationChip(scope: Locator, citationId: string): Locator {
  return scope.locator(`button[data-citation-id="${citationId}"]`);
}

// Opens the collapsed details; a no-op once they are open.
async function openInvestigationDetails(page: Page): Promise<Locator> {
  const toggle: Locator = detailsToggle(page);
  if ((await toggle.getAttribute("aria-expanded")) !== "true") {
    await toggle.click();
  }
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  return investigationDetails(page);
}

/*
 * The queries sit behind the collapsed details, on the Evidence tab. Safe to
 * call again: it only opens and selects what is not open and selected yet.
 */
async function openEvidence(page: Page): Promise<Locator> {
  await openInvestigationDetails(page);
  const tab: Locator = detailsTab(page, "Evidence");
  if ((await tab.getAttribute("aria-selected")) !== "true") {
    await tab.click();
  }
  await expect(tab).toHaveAttribute("aria-selected", "true");
  const list: Locator = evidenceList(page);
  await expect(list).toBeVisible();
  return list;
}

async function expandEvidence(
  page: Page,
  citationId: string,
): Promise<Locator> {
  await openEvidence(page);
  const row: Locator = evidenceRow(page, citationId);
  await evidenceToggle(row).click();
  await expect(evidenceToggle(row)).toHaveAttribute("aria-expanded", "true");
  const details: Locator = evidenceDetails(row);
  await expect(details).toBeVisible();
  return details;
}

async function expectRowsLoaded(details: Locator): Promise<void> {
  await expect(details.getByRole("group", { name: "Rows" })).toBeVisible();
  await expect(details.getByText("Loading rows")).toHaveCount(0);
}

async function definitionPairs(scope: Locator): Promise<Array<LabelledValue>> {
  return scope
    .locator("dl > div")
    .evaluateAll((rows: Array<Element>): Array<LabelledValue> => {
      return rows.map((row: Element): LabelledValue => {
        return {
          label: (row.querySelector("dt")?.textContent || "").trim(),
          value: (row.querySelector("dd")?.textContent || "").trim(),
        };
      });
    });
}

// The header's strip: the record's way through the project's states.
function stateStrip(page: Page): Locator {
  return hero(page).getByTestId("event-state-track");
}

/*
 * Each state of the strip as it reads: its name, how the record stands to
 * it, and what is said under it. A time keeps its parts whole with no-break
 * spaces; it is read here with plain ones, and the strip's own tests check
 * the spaces. An avatar's initials are no words of it.
 */
async function stripStates(page: Page): Promise<Array<StripState>> {
  return stateStrip(page)
    .getByRole("listitem")
    .evaluateAll((steps: Array<Element>): Array<StripState> => {
      const noBreakSpace: string = String.fromCharCode(0xa0);
      const read: (element: Element | null) => string = (
        element: Element | null,
      ): string => {
        const copy: Element | undefined = element?.cloneNode(true) as
          | Element
          | undefined;
        for (const hidden of copy?.querySelectorAll("[aria-hidden='true']") ||
          []) {
          hidden.remove();
        }
        return (copy?.textContent || "").trim();
      };

      return steps.map((step: Element): StripState => {
        const part: (name: string) => Array<Element> = (
          name: string,
        ): Array<Element> => {
          return Array.from(
            step.querySelectorAll(`[data-testid='event-state-track-${name}']`),
          );
        };
        const result: StripState = {
          name: read(part("name")[0] || null),
          standing: step.getAttribute(
            "data-standing",
          ) as StripState["standing"],
        };
        const time: string = read(step.querySelector("time"));
        if (time) {
          result.time = time.split(noBreakSpace).join(" ");
        }
        const mover: string = read(part("mover")[0] || null);
        if (mover) {
          result.mover = mover;
        }
        const notes: Array<string> = part("note").map(read);
        if (notes.length > 0) {
          result.notes = notes;
        }
        return result;
      });
    });
}

// The strip's line where the record has gone, and where it has not (gray-400, gray-200).
const LINE_WALKED: string = "rgb(156, 163, 175)";
const LINE_AHEAD: string = "rgb(229, 231, 235)";
// A dot with nothing in it: a state still to come, or one that was skipped.
const HOLLOW: string = "rgb(255, 255, 255)";

// A state's dot, the line from it to the next, and how bold its name is.
interface StripStepLook {
  dot: string;
  line: string | null;
  weight: string;
}

async function stripLooks(page: Page): Promise<Array<StripStepLook>> {
  return stateStrip(page)
    .getByRole("listitem")
    .evaluateAll((steps: Array<Element>): Array<StripStepLook> => {
      return steps.map((step: Element): StripStepLook => {
        const dot: Element = step.querySelector(
          "[data-testid='event-state-track-dot']",
        )!;
        const line: Element | null = dot.nextElementSibling;
        return {
          dot: getComputedStyle(dot).backgroundColor,
          line: line ? getComputedStyle(line).backgroundColor : null,
          weight: getComputedStyle(
            step.querySelector("[data-testid='event-state-track-name']")!,
          ).fontWeight,
        };
      });
    });
}

/*
 * The header's facts as they read: a fact that names people - the Incident
 * Commander, the owners - lists their names, without the avatars' initials;
 * one that names things - an episode, status pages, one under another -
 * lists them, then how many more; and any other is its words.
 */
async function heroFacts(header: Locator): Promise<Array<LabelledValue>> {
  return header
    .locator("dl > div")
    .evaluateAll((rows: Array<Element>): Array<LabelledValue> => {
      return rows.map((row: Element): LabelledValue => {
        const value: HTMLElement | null = row.querySelector("dd");
        const names: Array<string> = Array.from(
          value?.querySelectorAll("[data-testid='event-person-name']") || [],
        ).map((name: Element): string => {
          return (name.textContent || "").trim();
        });
        const list: Element | null =
          value?.querySelector("[data-testid$='-links']") || null;
        const listed: Array<string> = list
          ? Array.from(list.children).map((child: Element): string => {
              return (child.textContent || "").trim();
            })
          : [];
        const more: Array<string> = listed.filter((text: string): boolean => {
          return text.startsWith("+");
        });
        const things: string = listed
          .filter((text: string): boolean => {
            return !text.startsWith("+");
          })
          .join(", ");
        return {
          label: (row.querySelector("dt")?.textContent || "").trim(),
          value:
            names.length > 0
              ? names.join(", ")
              : list && listed.length > 0
                ? [things, ...more].join(" ")
                : // Lines run on; a number stays held to its unit (#8779).
                  (value?.innerText || "")
                    .split(/[ \t\r\n]+/)
                    .join(" ")
                    .trim(),
        };
      });
    });
}

/*
 * How long, as the header's top row says it beside the severity: its words
 * and the duration after them, read as "Lasted 11 minutes".
 */
async function heroDuration(header: Locator): Promise<string> {
  const duration: Locator = header.getByTestId("event-header-duration");

  if ((await duration.count()) === 0) {
    return "";
  }

  return (await duration.locator(":scope > span").allTextContents())
    .map((words: string): string => {
      return words.trim();
    })
    .join(" ");
}

async function expectHeroDuration(
  header: Locator,
  text: string,
): Promise<void> {
  // Each number held to its unit (#8779): a failure says which space it read.
  await expect
    .poll(async (): Promise<string> => {
      return withSpacesShown(await heroDuration(header));
    })
    .toBe(withSpacesShown(text));
}

async function detailLabels(scope: Locator): Promise<Array<string>> {
  return (await scope.locator("label").allInnerTexts())
    .map((text: string): string => {
      return text.trim();
    })
    .filter((text: string): boolean => {
      return text.length > 0;
    });
}

/*
 * Pills and their neighbours are separate inline elements with no text
 * between them, so the rendered text (innerText) is what reads "Lasted 11
 * minutes"; textContent would run the words together.
 */
async function expectRenderedText(
  locator: Locator,
  text: string,
): Promise<void> {
  await expect(locator).toContainText(text, { useInnerText: true });
}

// Whether an element cuts its own content off (a clamp or a truncation).
async function isOverflowing(locator: Locator): Promise<boolean> {
  return locator.evaluate((element: Element): boolean => {
    return (
      element.scrollHeight > element.clientHeight + 1 ||
      element.scrollWidth > element.clientWidth + 1
    );
  });
}

async function expectNoErrorStates(page: Page): Promise<void> {
  await expect(page.getByText("This page stopped working")).toHaveCount(0);
  await expect(
    page.getByText("Part of this page ran into a problem"),
  ).toHaveCount(0);
  await expect(page.getByText(/^Cannot load /)).toHaveCount(0);
  await expect(page.getByText(/^Could not refresh /)).toHaveCount(0);
}

/*
 * Records whether the first-load skeleton is ever mounted again, so a test
 * can prove a refresh happened in place.
 */
async function watchForSkeleton(page: Page): Promise<void> {
  await page.evaluate((): void => {
    const target: { __skeletonSeen?: boolean } = window as unknown as {
      __skeletonSeen?: boolean;
    };
    target.__skeletonSeen = false;
    new MutationObserver((): void => {
      if (
        document.querySelector("[data-testid='event-overview-skeleton-hero']")
      ) {
        target.__skeletonSeen = true;
      }
    }).observe(document.body, { childList: true, subtree: true });
  });
}

async function skeletonWasSeen(page: Page): Promise<boolean> {
  return page.evaluate((): boolean => {
    return Boolean(
      (window as unknown as { __skeletonSeen?: boolean }).__skeletonSeen,
    );
  });
}

/*
 * ---------------------------------------------------------------------------
 * AI investigation report
 * ---------------------------------------------------------------------------
 */

test.describe("AI investigation report", () => {
  test("the summary is the card's first section, above the report", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const investigation: Locator = investigationCard(page);
    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Completed",
    );
    await expect(investigation).toContainText(
      "What OneUptime AI found, and what it is doing about it.",
    );

    const summary: Locator = summarySection(page);
    await expect(summary.getByRole("heading", { level: 3 })).toHaveText(
      "Summary",
    );
    // The TL;DR is the section's lead line; it no longer wears a chip.
    await expect(summary.getByText("TL;DR", { exact: true })).toHaveCount(0);
    await expect(
      summary.getByText(INCIDENT_TLDR, { exact: true }),
    ).toBeVisible();
    await expect(summary).toContainText(
      "Checkout API p95 latency passed 2s at 18:01 UTC because checkout-api restarted at 17:52",
    );
    // The raw marker never reaches the page: it is a chip.
    await expect(summary).not.toContainText("[C2]");
    await expectAbove(summary, reportSection(page), "summary before report");

    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/incident",
    );
    expect(requests[0]?.body).toEqual({ incidentId: INCIDENT_ID });
  });

  test("the report lays out its sections in order without the brand heading or server blocks", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const investigation: Locator = investigationCard(page);
    const report: Locator = reportSection(page);
    /*
     * No title of its own: the card's title already names the report, whose
     * sections sit directly in the card under h3s like the Summary's.
     */
    await expect(
      report.getByRole("heading", { name: "Investigation report" }),
    ).toHaveCount(0);
    await expect(report.getByRole("heading", { level: 3 })).toHaveText([
      "Most likely root cause",
      "Evidence",
      "Suggested next steps",
    ]);
    // The Summary was lifted out, not repeated.
    await expect(report.getByRole("heading", { name: "Summary" })).toHaveCount(
      0,
    );

    /*
     * The caveat and Copy report close the report, after its last section.
     * There is no separate "AI generated" pill beside Copy report.
     */
    const caveat: Locator = report.getByText(REPORT_CAVEAT, { exact: true });
    await expect(caveat).toBeVisible();
    await expect(report.getByText("AI generated", { exact: true })).toHaveCount(
      0,
    );
    const copyReport: Locator = report.getByRole("button", {
      name: "Copy report",
    });
    await expect(copyReport).toBeVisible();
    await expectAbove(
      report.getByRole("heading", { name: "Suggested next steps" }),
      caveat,
      "the last section before the caveat",
    );

    // The root cause is a plain section, not an amber callout.
    const rootCause: Locator = report.locator(
      "section[data-section-kind='RootCause']",
    );
    await expect(rootCause).not.toHaveClass(/border|bg-|ring|rounded|shadow/);
    await expect(rootCause).toContainText(
      "Release 2026.09.14-2 of checkout-api started at 17:52:04",
    );
    await expect(
      report.locator("section[data-section-kind='Evidence'] li"),
    ).toHaveCount(5);
    await expect(
      report.locator("section[data-section-kind='NextSteps'] li"),
    ).toHaveCount(3);

    await expect(investigation).not.toContainText(
      "Automated Root Cause Analysis",
    );
    /*
     * The report is prose only: the queries it cites live in the details
     * section below it, not in the report and not in its markdown block.
     */
    await expect(report).not.toContainText("Evidence checked");
    await expect(report).not.toContainText("row(s)");
    await expect(report).not.toContainText(
      "Investigated automatically by OneUptime AI",
    );
    await expect(evidenceList(page)).toHaveCount(1);
    await expect(namedList(report, "Evidence checked")).toHaveCount(0);
    await expectAbove(report, investigationDetails(page), "report first");

    /*
     * What the run did and the read-only guarantee stay on the card while the
     * details are collapsed; tokens and the model wait inside them. Eleven
     * steps: starting and its ten queries. Its three model calls answered,
     * and a call that answered is no step of its own (issue #6437).
     */
    const usage: Locator = namedList(
      investigationDetails(page),
      "Investigation usage",
    );
    await expect(usage).toBeVisible();
    await expect(usage.getByRole("listitem")).toHaveText([
      "10 telemetry queries",
      "11 steps",
      READ_ONLY,
    ]);
    await expect(namedList(investigation, "Investigation usage")).toHaveCount(
      1,
    );
    const cost: Locator = namedList(
      investigationDetails(page),
      "Model and tokens",
    );
    await expect(cost).toBeHidden();
    await openInvestigationDetails(page);
    await expect(cost.getByRole("listitem")).toHaveText([
      "48,212 tokens",
      "Model claude-sonnet-4-5",
    ]);
  });

  test("Copy report copies the report exactly as published", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.addInitScript((): void => {
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: {
          writeText: async (text: string): Promise<void> => {
            (window as unknown as { __copiedText?: string }).__copiedText =
              text;
          },
        },
      });
    });
    await openAiReady(page, INCIDENT_PAGE);

    await reportSection(page)
      .getByRole("button", { name: "Copy report" })
      .click();
    await expect
      .poll(async (): Promise<string> => {
        return page.evaluate((): string => {
          return (
            (window as unknown as { __copiedText?: string }).__copiedText || ""
          );
        });
      })
      .toMatch(/^## .*AI — Automated Root Cause Analysis/);

    const copied: string = await page.evaluate((): string => {
      return (
        (window as unknown as { __copiedText?: string }).__copiedText || ""
      );
    });
    expect(copied).toContain("**Summary** — Checkout API p95 latency");
    expect(copied).toContain("**Evidence checked**");
    expect(copied).toContain("- **[C10]** Incident #1042 timeline (1 entry)");
    expect(copied).toContain("*Investigated automatically by OneUptime AI");
  });

  test("incident references link to the incidents the server resolved", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const summary: Locator = summarySection(page);
    const references: ReadonlyArray<{
      number: number;
      title: string;
    }> = [
      {
        number: 1017,
        title: "#1017 · Checkout API p95 latency above 2s · Resolved",
      },
      {
        number: 1029,
        title: "#1029 · Checkout requests timing out on orders-db · Resolved",
      },
      {
        number: 1036,
        title: "#1036 · Checkout API p95 latency above 2s · Resolved",
      },
    ];
    for (const reference of references) {
      const link: Locator = referenceLink(summary, `#${reference.number}`);
      await expect(link).toHaveAttribute(
        "href",
        incidentPath(reference.number),
      );
      await expect(link).toHaveAttribute("title", reference.title);
      await expect(
        summary.getByRole("link", { name: reference.title, exact: true }),
      ).toHaveCount(1);
      await expect(link).toHaveClass(/bg-indigo-50/);
    }

    // Summary, root cause and next steps each mention all three.
    const investigation: Locator = investigationCard(page);
    await expect(
      investigation.locator("a[href]").filter({ hasText: /^#10(17|29|36)$/ }),
    ).toHaveCount(9);

    // Report prose never links anywhere but a resolved dashboard page.
    const hrefs: Array<string> = await reportSection(page)
      .locator("a[href]")
      .evaluateAll((links: Array<Element>): Array<string> => {
        return links.map((link: Element): string => {
          return link.getAttribute("href") || "";
        });
      });
    expect(hrefs.length).toBeGreaterThan(0);
    for (const href of hrefs) {
      expect(href).toMatch(new RegExp(`^${DASHBOARD}/incidents/20000000-`));
    }
  });

  test("clicking a reference opens that incident on the same route and loads its data", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    await referenceLink(summarySection(page), "#1029").click();

    await expect(page).toHaveURL(new RegExp(`${incidentPath(1029)}$`));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      "#1029 Checkout requests timing out on orders-db",
    );
    await expectHeroDuration(hero(page), `Lasted ${withUnit(51, "minutes")}`);
    await expect(
      page.getByText("Checkout requests timing out on orders-db").first(),
    ).toBeVisible();

    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return (await apiRequestsTo(page, "/ai-investigation/incident")).map(
          (request: RecordedApiRequest): unknown => {
            return request.body["incidentId"];
          },
        );
      })
      .toContain(uuid("20000000", 1029));
    const state: FixtureState = await fixture(page);
    expect(
      state.getItemRequests.some((request: RecordedModelRequest): boolean => {
        return (
          request.modelName === "Incident" &&
          request.id === uuid("20000000", 1029)
        );
      }),
    ).toBe(true);

    /*
     * #1029 has no investigation: the card says so in its own words, with
     * nothing of #1042's report, and there is no header summary.
     */
    await expect(card(page, "Incident Feed")).toBeVisible();
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Not investigated");
    await expect(summarySection(page)).toHaveCount(0);
    await expect(reportSection(page)).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "View full report" }),
    ).toHaveCount(0);
    await expect(page.getByText(INCIDENT_TLDR)).toHaveCount(0);

    await page.goBack();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      INCIDENT_PAGE.pageTitle,
    );
    await selectOverviewTab(page, "Telemetry & AI");
    // Back on #1042, its report is folded to its summary again.
    await expect(foldedReportSummary(page)).toHaveText(INCIDENT_TLDR);
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "false");
    // Its run recorded no impact numbers: the summary alone, as before.
    await expect(foldedImpact(page)).toHaveCount(0);
    await expectNoErrorStates(page);
  });

  test("a citation chip expands its evidence row and loads the rows once", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const summary: Locator = summarySection(page);
    await expect(summary.locator("button[data-citation-id]")).toHaveText([
      "C2",
      "C3",
      "C6",
      "C1",
    ]);
    const chip: Locator = summary.getByRole("button", {
      name: 'Citation C1: Incident search "checkout latency" (3 found)',
      exact: true,
    });
    await expect(chip).toHaveAttribute(
      "title",
      'Incident search "checkout latency" (3 found)',
    );
    // The tooltip keeps the raw label; the spoken label reads local times.
    await expect(citationChip(summary, "C2")).toHaveAttribute(
      "title",
      "P95(http.server.request.duration), 2026-09-14T17:00:00.000Z – 2026-09-14T18:20:00.000Z",
    );
    await expect(citationChip(summary, "C2")).toHaveAttribute(
      "aria-label",
      "Citation C2: P95(http.server.request.duration), Sep 14, 5:00 PM – 6:20 PM",
    );

    expect(await evidenceRequestsFor(page, "C1")).toEqual([]);
    /*
     * The queries start collapsed behind the details, so the chip has to open
     * them itself before it can reveal its row.
     */
    await expect(detailsToggle(page)).toHaveAttribute("aria-expanded", "false");
    await expect(evidenceList(page)).toBeHidden();
    await chip.click();

    // First: the highlight only lasts two seconds.
    const row: Locator = evidenceRow(page, "C1");
    await expect(row).toHaveAttribute("data-highlighted", "true");
    await expect(detailsToggle(page)).toHaveAttribute("aria-expanded", "true");
    await expect(detailsTab(page, "Evidence")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    const toggle: Locator = evidenceToggle(row);
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(row).toBeInViewport();
    await expect(toggle).toBeFocused();

    const details: Locator = evidenceDetails(row);
    await expect(details).toHaveAttribute(
      "id",
      (await toggle.getAttribute("aria-controls")) || "missing",
    );
    await expectRowsLoaded(details);
    await expect(
      details.getByRole("button", { name: /^#1036 · Checkout API p95/ }),
    ).toBeVisible();

    const requests: Array<RecordedApiRequest> = await evidenceRequestsFor(
      page,
      "C1",
    );
    expect(requests).toHaveLength(1);
    expect(requests[0]?.method).toBe("POST");
    expect(requests[0]?.body).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID,
      investigationRunId: INCIDENT_RUN_ID,
      citationId: "C1",
    });

    // The highlight is brief.
    await expect(row).not.toHaveAttribute("data-highlighted", "true", {
      timeout: 6000,
    });

    // Collapse and expand again: cached, no second request.
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(details).toBeHidden();
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(
      details.getByRole("button", { name: /^#1029 · Checkout requests/ }),
    ).toBeVisible();
    await expect(details.getByText("Loading rows")).toHaveCount(0);

    // A chip for an already expanded row keeps it open, still one request.
    await citationChip(reportSection(page), "C1").first().click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(row).toHaveAttribute("data-highlighted", "true");
    expect(await evidenceRequestsFor(page, "C1")).toHaveLength(1);
    expect(
      await apiRequestsTo(page, "/ai-investigation/evidence"),
    ).toHaveLength(1);
  });

  test("the header summary shows the TL;DR and View full report focuses the panel", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const header: Locator = hero(page);
    await expect(
      header.getByText("AI root cause analysis", { exact: true }),
    ).toBeVisible();
    await expect(
      header.getByText(INCIDENT_TLDR, { exact: true }),
    ).toBeVisible();
    const viewReport: Locator = header.getByRole("button", {
      name: "View full report",
    });
    await expect(viewReport).toHaveAttribute(
      "aria-controls",
      "ai-investigation",
    );
    await expect(
      page
        .getByRole("status")
        .filter({ hasText: "AI root cause analysis ready." }),
    ).toHaveCount(1);

    await viewReport.click();
    const panel: Locator = page.locator("#ai-investigation");
    await expect(panel).toBeFocused();
    await expect(panel).toBeInViewport();
    await expect(panel).toHaveAttribute("role", "region");
  });

  test("the header summary keeps View full report beside its heading on a wide screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const header: Locator = hero(page);
    const heading: Locator = header.getByRole("heading", {
      level: 2,
      name: "AI root cause analysis",
    });
    const viewReport: Locator = header.getByRole("button", {
      name: "View full report",
    });
    const tldr: Locator = header.getByText(INCIDENT_TLDR, { exact: true });
    await expect(tldr).toBeVisible();

    const [headingBox, buttonBox] = (await documentBoxes(page, [
      heading,
      viewReport,
    ])) as [Box, Box];
    expect(
      Math.abs(
        buttonBox.y +
          buttonBox.height / 2 -
          (headingBox.y + headingBox.height / 2),
      ),
      "View full report shares the heading's row",
    ).toBeLessThanOrEqual(2);
    await expectAbove(viewReport, tldr, "the summary starts below that row");
    // A short TL;DR fits in three lines: nothing to expand.
    await expect(
      header.getByRole("button", { name: /^Show (more|less)$/ }),
    ).toHaveCount(0);
  });

  test("a long header TL;DR arrives whole, clamps on a phone and expands in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE, "tldr=long");

    const header: Locator = hero(page);
    const heading: Locator = header.getByRole("heading", {
      level: 2,
      name: "AI root cause analysis",
    });
    const tldr: Locator = header.getByText(INCIDENT_LONG_TLDR, {
      exact: true,
    });
    const viewReport: Locator = header.getByRole("button", {
      name: "View full report",
    });

    // All 320 characters the server stored, with no ellipsis of our own.
    expect(INCIDENT_LONG_TLDR).toHaveLength(320);
    await expect(tldr).toHaveText(INCIDENT_LONG_TLDR);

    // The heading gets the whole row on a phone, so it is not cut short.
    expect(await isOverflowing(heading), "heading is truncated").toBe(false);

    const showMore: Locator = header.getByRole("button", {
      name: "Show more",
    });
    await expect(showMore).toBeVisible();
    await expect(showMore).toHaveAttribute("aria-expanded", "false");
    expect(await isOverflowing(tldr), "summary is clamped").toBe(true);

    // View full report drops below the summary, level with Show more.
    await expectAbove(
      tldr,
      viewReport,
      "View full report is under the summary",
    );
    const [toggleBox, buttonBox] = (await documentBoxes(page, [
      showMore,
      viewReport,
    ])) as [Box, Box];
    expect(
      Math.abs(
        buttonBox.y +
          buttonBox.height / 2 -
          (toggleBox.y + toggleBox.height / 2),
      ),
      "View full report shares Show more's row",
    ).toBeLessThanOrEqual(2);
    expect(buttonBox.x).toBeGreaterThanOrEqual(toggleBox.x + toggleBox.width);

    await showMore.click();
    const showLess: Locator = header.getByRole("button", {
      name: "Show less",
    });
    await expect(showLess).toHaveAttribute("aria-expanded", "true");
    expect(await isOverflowing(tldr), "expanded summary is clipped").toBe(
      false,
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    await showLess.click();
    await expect(showMore).toHaveAttribute("aria-expanded", "false");
    await expect(showMore).toBeFocused();
    expect(await isOverflowing(tldr)).toBe(true);

    await viewReport.click();
    await expect(page.locator("#ai-investigation")).toBeFocused();
  });

  test("verdict buttons record Confirmed, then a changed verdict", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const investigation: Locator = investigationCard(page);
    const rating: Locator = investigation.getByRole("group", {
      name: VERDICT_QUESTION,
    });
    await rating.getByRole("button", { name: "Confirmed" }).click();
    await expect(
      investigation.getByText("You confirmed this analysis"),
    ).toBeVisible();

    await expect
      .poll(async (): Promise<number> => {
        return (await apiRequestsTo(page, "/ai-investigation/verdict")).length;
      })
      .toBe(1);
    expect(
      (await apiRequestsTo(page, "/ai-investigation/verdict"))[0]?.body,
    ).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID,
      investigationRunId: INCIDENT_RUN_ID,
      verdict: "Confirmed",
    });

    await investigation
      .getByRole("button", { name: "Change", exact: true })
      .click();
    await rating.getByRole("button", { name: "Rejected" }).click();
    await expect(
      investigation.getByText("You rejected this analysis"),
    ).toBeVisible();
    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return (await apiRequestsTo(page, "/ai-investigation/verdict")).map(
          (request: RecordedApiRequest): unknown => {
            return request.body["verdict"];
          },
        );
      })
      .toEqual(["Confirmed", "Rejected"]);
  });

  test("?fail=verdict rolls the verdict back and says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "fail=verdict");

    const investigation: Locator = investigationCard(page);
    await investigation
      .getByRole("group", { name: VERDICT_QUESTION })
      .getByRole("button", { name: "Confirmed" })
      .click();
    await expect(
      investigation.getByText("Could not save your verdict"),
    ).toBeVisible();
    await expect(investigation).toContainText(
      "You do not have permission to rate this investigation.",
    );
    await expect(
      investigation.getByText("You confirmed this analysis"),
    ).toHaveCount(0);
    // The header rolls back with the panel.
    await expect(hero(page).getByText(/by a responder$/)).toHaveCount(0);
    await expect(
      hero(page).getByText(INCIDENT_TLDR, { exact: true }),
    ).toHaveCSS("color", SUMMARY_COLOR);
  });

  test("a rating shows in the header at once, and a changed one replaces it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const header: Locator = hero(page);
    const investigation: Locator = investigationCard(page);
    const rating: Locator = investigation.getByRole("group", {
      name: VERDICT_QUESTION,
    });
    const tldr: Locator = header.getByText(INCIDENT_TLDR, { exact: true });
    const rejected: Locator = header.getByText("Rejected by a responder", {
      exact: true,
    });
    const confirmed: Locator = header.getByText("Confirmed by a responder", {
      exact: true,
    });

    await expect(tldr).toHaveCSS("color", SUMMARY_COLOR);
    await expect(header.getByText(/by a responder$/)).toHaveCount(0);

    await rating.getByRole("button", { name: "Rejected" }).click();
    await expect(rejected).toBeVisible();
    await expect(rejected).toHaveAttribute("data-verdict", "Rejected");
    // Still there to read, no longer presented as the root cause.
    await expect(tldr).toBeVisible();
    await expect(tldr).toHaveCSS("color", REJECTED_SUMMARY_COLOR);

    await investigation
      .getByRole("button", { name: "Change", exact: true })
      .click();
    await rating.getByRole("button", { name: "Confirmed" }).click();
    await expect(confirmed).toBeVisible();
    await expect(rejected).toHaveCount(0);
    await expect(tldr).toHaveCSS("color", SUMMARY_COLOR);

    // Both ratings were saved, in order.
    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return (await apiRequestsTo(page, "/ai-investigation/verdict")).map(
          (request: RecordedApiRequest): unknown => {
            return request.body["verdict"];
          },
        );
      })
      .toEqual(["Rejected", "Confirmed"]);
  });

  test("a saved verdict shows beside the heading when the page opens", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "verdict=confirmed");

    const header: Locator = hero(page);
    const heading: Locator = header.getByRole("heading", {
      level: 2,
      name: "AI root cause analysis",
    });
    const badge: Locator = header.getByText("Confirmed by a responder", {
      exact: true,
    });
    await expect(badge).toBeVisible();
    await expect(header.getByText(INCIDENT_TLDR, { exact: true })).toHaveCSS(
      "color",
      SUMMARY_COLOR,
    );

    // One row: icon and heading, the badge, then View full report.
    const [headingBox, badgeBox, buttonBox] = (await documentBoxes(page, [
      heading,
      badge,
      header.getByRole("button", { name: "View full report" }),
    ])) as [Box, Box, Box];
    const middle: (box: Box) => number = (box: Box): number => {
      return box.y + box.height / 2;
    };
    expect(Math.abs(middle(badgeBox) - middle(headingBox))).toBeLessThanOrEqual(
      2,
    );
    expect(
      Math.abs(middle(buttonBox) - middle(headingBox)),
    ).toBeLessThanOrEqual(2);

    await showFullReport(page);
    await expect(
      investigationCard(page).getByText("You confirmed this analysis"),
    ).toBeVisible();
    expect(badgeBox.x).toBeGreaterThanOrEqual(headingBox.x + headingBox.width);
    expect(buttonBox.x).toBeGreaterThanOrEqual(badgeBox.x + badgeBox.width);
  });

  test("the alert header shows its own saved verdict", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE, "verdict=rejected");

    const header: Locator = hero(page);
    await expect(
      header.getByText("Rejected by a responder", { exact: true }),
    ).toBeVisible();
    await expect(header.getByText(ALERT_TLDR, { exact: true })).toHaveCSS(
      "color",
      REJECTED_SUMMARY_COLOR,
    );
  });

  test("on a phone a verdict wraps under the heading without cutting it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE, "verdict=rejected&tldr=long");

    const header: Locator = hero(page);
    const heading: Locator = header.getByRole("heading", {
      level: 2,
      name: "AI root cause analysis",
    });
    const badge: Locator = header.getByText("Rejected by a responder", {
      exact: true,
    });
    const tldr: Locator = header.getByText(INCIDENT_LONG_TLDR, {
      exact: true,
    });
    await expect(badge).toBeVisible();

    expect(await isOverflowing(heading), "heading is truncated").toBe(false);
    expect(await isOverflowing(badge), "badge is cut off").toBe(false);
    const [headingBox, badgeBox] = (await documentBoxes(page, [
      heading,
      badge,
    ])) as [Box, Box];
    expect(badgeBox.y).toBeGreaterThanOrEqual(headingBox.y + headingBox.height);
    await expectAbove(badge, tldr, "the badge is above the summary");
    await expect(tldr).toHaveCSS("color", REJECTED_SUMMARY_COLOR);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("beside a tablet's side menu the heading keeps its row whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    // 768px: the side menu is out and the header card is at its narrowest.
    await page.setViewportSize({ width: 768, height: 1024 });
    await openReady(page, INCIDENT_PAGE, "verdict=rejected");

    const header: Locator = hero(page);
    const heading: Locator = header.getByRole("heading", {
      level: 2,
      name: "AI root cause analysis",
    });
    const badge: Locator = header.getByText("Rejected by a responder", {
      exact: true,
    });
    const tldr: Locator = header.getByText(INCIDENT_TLDR, { exact: true });
    const viewReport: Locator = header.getByRole("button", {
      name: "View full report",
    });
    await expect(badge).toBeVisible();

    expect(await isOverflowing(heading), "heading is truncated").toBe(false);
    // The report button waits in the bottom row, under the summary.
    await expectAbove(
      tldr,
      viewReport,
      "View full report is under the summary",
    );
    await expectAbove(badge, tldr, "the badge is above the summary");
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    await viewReport.click();
    await expect(page.locator("#ai-investigation")).toBeFocused();
  });

  /*
   * The fix in the code the investigation recommends is a fix, so the
   * Remediation step offers it (block 43): "Act on this investigation" was
   * a row of the investigation's own.
   */
  test("?codefix=act: Open fix pull request on the Remediation step starts one from this run", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "codefix=act");

    const remediation: Locator = remediationStep(page);
    const codeFix: Locator = remediation.getByTestId("remediation-code-fix");
    await expect(codeFix.getByTestId("remediation-code-fix-text")).toHaveText(
      "The investigation found the cause in the code.",
    );
    // Why OneUptime AI did not open it on its own, and the switch that would.
    await expect(codeFix.getByTestId("remediation-code-fix-why")).toHaveText(
      'OneUptime AI opens one on its own only while "Fix new incidents automatically" is on.',
    );
    await expect(
      codeFix.getByRole("link", { name: "Turn on for incidents" }),
    ).toHaveAttribute("href", INCIDENT_AI_SETTINGS_HREF);
    await expect(
      investigationCard(page).getByRole("heading", {
        name: "Act on this investigation",
      }),
    ).toHaveCount(0);
    await expect(
      investigationStep(page).getByRole("button", { name: OPEN_FIX_PR }),
    ).toHaveCount(0);

    await codeFix
      .getByRole("button", { name: OPEN_FIX_PR, exact: true })
      .click();

    // Asked for: it is being written now, with where to follow it.
    await expect(codeFix.getByTestId("remediation-code-fix-text")).toHaveText(
      "A pull request that fixes the code is being written.",
    );
    await expect(
      codeFix.getByRole("link", { name: "View progress" }),
    ).toHaveAttribute("href", new RegExp(`${FIX_TASK_ID}$`));
    await expect(stepPillWords(remediation, "remediation")).toHaveText(
      "Fixing…",
    );
    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/create-fix-task",
    );
    expect(requests).toHaveLength(1);
    expect(requests[0]?.body).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID,
      investigationRunId: INCIDENT_RUN_ID,
    });
  });

  test("?codefix=act&fail=create-fix-task says why no pull request was opened", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "codefix=act&fail=create-fix-task");

    const codeFix: Locator = remediationStep(page).getByTestId(
      "remediation-code-fix",
    );
    await codeFix
      .getByRole("button", { name: OPEN_FIX_PR, exact: true })
      .click();
    const notice: Locator = codeFix.getByTestId("remediation-code-fix-error");
    await expect(notice).toContainText("Could not open the pull request");
    await expect(notice).toContainText(
      "No AI agent is online for this project.",
    );
    // Still on offer: nothing was started.
    await expect(codeFix.getByTestId("remediation-code-fix-text")).toHaveText(
      "The investigation found the cause in the code.",
    );
    await expect(
      codeFix.getByRole("button", { name: OPEN_FIX_PR, exact: true }),
    ).toBeEnabled();
  });

  test("the feed shows a compact AI item and unfolds the full report in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const feed: Locator = card(page, "Incident Feed");
    const item: Locator = feed
      .getByRole("listitem")
      .filter({ hasText: "OneUptime AI posted a root cause analysis" });
    await expect(item).toHaveCount(1);
    await expect(item).toContainText("Most likely root cause:");
    await expect(item).toContainText(
      "This is the same pool exhaustion recorded on prior incidents #1017, #1029 and #1036.",
    );
    await expect(item).not.toContainText("[C");
    await expect(item).not.toContainText("Evidence checked");
    await expect(item).not.toContainText("Automated Root Cause Analysis");
    await expect(item).not.toContainText("Suggested next steps");

    const toggle: Locator = item.getByRole("button", {
      name: "Show the full report",
    });
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await toggle.click();

    // Under the entry, where it was asked for: no dialog over the page.
    await expect(page.getByRole("dialog")).toHaveCount(0);
    const report: Locator = item.getByTestId("feed-entry-details");
    await expect(report).toBeVisible();
    await expect(
      item.getByRole("button", { name: "Hide details" }),
    ).toHaveAttribute("aria-expanded", "true");
    await expect(report).toContainText("Most likely root cause");
    await expect(report).toContainText("Suggested next steps");
    await expect(report).toContainText("Evidence checked");
    await expect(report).toContainText(
      "Incident #1042 timeline (1 entry) — 1 row(s)",
    );
    await expect(report).toContainText(
      "Investigated automatically by OneUptime AI",
    );
    // Safe mode: nothing in the report is an image.
    await expect(report.locator("img")).toHaveCount(0);

    await item.getByRole("button", { name: "Hide details" }).click();
    await expect(report).toHaveCount(0);
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
  });

  test("the alert page shows its report, references and header summary", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, ALERT_PAGE);

    const investigation: Locator = investigationCard(page);
    await expect(investigation).toContainText(
      "What OneUptime AI found, and what it is doing about it.",
    );
    await expect(summarySection(page)).toContainText(ALERT_TLDR);
    const reference: Locator = referenceLink(summarySection(page), "#298");
    await expect(reference).toHaveAttribute("href", alertPath(298));
    await expect(reference).toHaveAttribute(
      "title",
      "#298 · Payment webhook 5xx rate above 5% · Resolved",
    );
    await expect(
      reportSection(page).getByRole("heading", { level: 3 }),
    ).toHaveText([
      "Most likely root cause",
      "Evidence",
      "Suggested next steps",
    ]);
    // The alert's run keeps the same collapsed details under its report.
    await expect(detailsToggle(page)).toHaveAccessibleName(
      "Evidence and activity",
    );
    await openInvestigationDetails(page);
    await expect(
      namedList(investigationDetails(page), "Model and tokens").getByRole(
        "listitem",
      ),
    ).toHaveText(["41,876 tokens", "Model claude-sonnet-4-5"]);

    const header: Locator = hero(page);
    await expect(header.getByText(ALERT_TLDR, { exact: true })).toBeVisible();
    await header.getByRole("button", { name: "View full report" }).click();
    await expect(page.locator("#ai-investigation")).toBeFocused();

    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/alert",
    );
    expect(requests[0]?.body).toEqual({ alertId: ALERT_ID });

    // An alert reference opens the alert.
    await reference.click();
    await expect(page).toHaveURL(new RegExp(`${alertPath(298)}$`));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      "#298 Payment webhook 5xx rate above 5%",
    );
  });
});

/*
 * ---------------------------------------------------------------------------
 * Investigation details (evidence, activity and usage)
 * ---------------------------------------------------------------------------
 */

test.describe("investigation details", () => {
  /*
   * The report is the answer; the queries, the steps and the run's cost are
   * its working. They share one section under the report that stays out of
   * the way until a responder asks for it.
   */
  test("evidence, activity and usage share one section that starts collapsed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const investigation: Locator = investigationCard(page);
    const details: Locator = investigationDetails(page);
    await expect(details).toHaveCount(1);
    await expect(
      investigation.getByRole("region", {
        name: "Evidence and activity",
        exact: true,
      }),
    ).toBeVisible();
    await expectAbove(reportSection(page), details, "report before details");
    await expectAbove(
      details,
      investigation.getByRole("heading", { name: VERDICT_QUESTION }),
      "details before the rating",
    );
    // Neither the old usage strip nor the old activity disclosure is left.
    await expect(namedList(investigation, "Investigation usage")).toHaveCount(
      1,
    );
    await expect(investigation.getByText("Investigation activity")).toHaveCount(
      0,
    );

    const toggle: Locator = detailsToggle(page);
    await expect(details.getByRole("heading", { level: 3 })).toHaveText(
      "Evidence and activity",
    );
    await expect(toggle).toHaveAccessibleName("Evidence and activity");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    const body: Locator = page.locator(
      `[id="${(await toggle.getAttribute("aria-controls")) || "missing"}"]`,
    );
    await expect(body).toHaveCount(1);
    await expect(body).toBeHidden();
    await expect(
      details.getByRole("tablist", {
        name: "Investigation details",
        includeHidden: true,
      }),
    ).toBeHidden();
    await expect(evidenceList(page)).toBeHidden();
    await expect(namedList(details, "Model and tokens")).toBeHidden();
    await expect(namedList(details, "Investigation usage")).toBeVisible();

    // Enter on the toggle opens it like a click.
    await toggle.focus();
    await page.keyboard.press("Enter");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(body).toBeVisible();
    await expect(evidenceList(page)).toBeVisible();
    await expect(
      namedList(details, "Model and tokens").getByRole("listitem"),
    ).toHaveText(["48,212 tokens", "Model claude-sonnet-4-5"]);
    await expect(namedList(details, "Investigation usage")).toBeVisible();
    // Opening the section re-runs nothing.
    expect(await apiRequestsTo(page, "/ai-investigation/evidence")).toEqual([]);

    /*
     * The toggle stretches over the whole header, so a click on the usage
     * line under the title collapses the section too.
     */
    const usage: Locator = namedList(details, "Investigation usage");
    await usage.scrollIntoViewIfNeeded();
    const usageBox: Box | null = await usage.boundingBox();
    expect(usageBox, "usage line is on screen").not.toBeNull();
    await page.mouse.click(
      (usageBox?.x || 0) + (usageBox?.width || 0) / 2,
      (usageBox?.y || 0) + (usageBox?.height || 0) / 2,
    );
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(body).toBeHidden();
    await expect(evidenceList(page)).toBeHidden();
  });

  test("the Evidence and Activity tabs switch panels by click and arrow keys", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const details: Locator = await openInvestigationDetails(page);
    const evidenceTab: Locator = detailsTab(page, "Evidence");
    const activityTab: Locator = detailsTab(page, "Activity");
    const evidencePanel: Locator = detailsPanel(page, "Evidence");
    const activityPanel: Locator = detailsPanel(page, "Activity");
    await expect(
      details
        .getByRole("tablist", { name: "Investigation details" })
        .getByRole("tab"),
    ).toHaveCount(2);
    // Each tab names its panel and carries its count.
    await expect(evidenceTab).toHaveAccessibleName("Evidence checked 10");
    await expect(activityTab).toHaveAccessibleName("Activity 11");
    await expect(evidencePanel).toHaveAttribute(
      "id",
      (await evidenceTab.getAttribute("aria-controls")) || "missing",
    );
    await expect(activityPanel).toHaveAttribute(
      "id",
      (await activityTab.getAttribute("aria-controls")) || "missing",
    );

    // Evidence first, and only the selected tab is in the Tab order.
    await expect(evidenceTab).toHaveAttribute("aria-selected", "true");
    await expect(evidenceTab).toHaveAttribute("tabindex", "0");
    await expect(activityTab).toHaveAttribute("aria-selected", "false");
    await expect(activityTab).toHaveAttribute("tabindex", "-1");
    await expect(evidencePanel).toBeVisible();
    await expect(activityPanel).toBeHidden();

    await activityTab.click();
    await expect(activityTab).toHaveAttribute("aria-selected", "true");
    await expect(evidenceTab).toHaveAttribute("aria-selected", "false");
    await expect(activityPanel).toBeVisible();
    await expect(evidencePanel).toBeHidden();
    // A finished run shows its whole trail, not the live panel's recent tail.
    await expect(activityPanel).toContainText("Starting investigation");
    await expect(activityPanel).toContainText("Searching logs");
    await expect(activityPanel).toContainText("Reading trace");
    await expect(activityPanel).not.toContainText("earlier step");
    // The section keeps its name whichever tab is showing.
    await expect(detailsToggle(page)).toHaveAccessibleName(
      "Evidence and activity",
    );

    // Arrow keys, Home and End move the selection and focus together.
    await expect(activityTab).toBeFocused();
    await page.keyboard.press("ArrowLeft");
    await expect(evidenceTab).toBeFocused();
    await expect(evidenceTab).toHaveAttribute("aria-selected", "true");
    await expect(evidencePanel).toBeVisible();
    await page.keyboard.press("ArrowLeft");
    await expect(activityTab).toBeFocused();
    await expect(activityPanel).toBeVisible();
    await page.keyboard.press("Home");
    await expect(evidenceTab).toBeFocused();
    await expect(evidenceTab).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("End");
    await expect(activityTab).toBeFocused();
    await expect(activityTab).toHaveAttribute("aria-selected", "true");

    // The activity has nothing focusable, so its panel takes the next Tab.
    await page.keyboard.press("Tab");
    await expect(activityPanel).toBeFocused();

    // Collapsing and reopening keeps the reader on the tab they chose.
    await detailsToggle(page).click();
    await expect(activityPanel).toBeHidden();
    await openInvestigationDetails(page);
    await expect(activityTab).toHaveAttribute("aria-selected", "true");
    await expect(activityPanel).toBeVisible();
  });

  /*
   * A chip is the reader asking "what did you look at?": it opens collapsed
   * details on the Evidence tab, whatever tab they were left on, and hands
   * the row to the evidence list.
   */
  test("a citation chip opens the collapsed details on the Evidence tab", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    await openInvestigationDetails(page);
    await detailsTab(page, "Activity").click();
    await expect(detailsPanel(page, "Activity")).toBeVisible();
    await detailsToggle(page).click();
    await expect(detailsToggle(page)).toHaveAttribute("aria-expanded", "false");
    await expect(evidenceList(page)).toBeHidden();

    await citationChip(summarySection(page), "C3").click();
    await expect(detailsToggle(page)).toHaveAttribute("aria-expanded", "true");
    await expect(detailsTab(page, "Evidence")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(detailsPanel(page, "Activity")).toBeHidden();
    const row: Locator = evidenceRow(page, "C3");
    await expect(evidenceToggle(row)).toHaveAttribute("aria-expanded", "true");
    await expect(evidenceToggle(row)).toBeFocused();
    await expect(row).toHaveAttribute("data-highlighted", "true");
    await expect(row).toBeInViewport();
    await expectRowsLoaded(evidenceDetails(row));
    expect(await evidenceRequestsFor(page, "C3")).toHaveLength(1);

    // Again from the open section on Activity: back to the row, no refetch.
    await detailsTab(page, "Activity").click();
    await expect(evidenceList(page)).toBeHidden();
    await citationChip(reportSection(page), "C3").first().click();
    await expect(detailsTab(page, "Evidence")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(evidenceToggle(row)).toHaveAttribute("aria-expanded", "true");
    await expect(evidenceToggle(row)).toBeFocused();
    await expect(row).toBeInViewport();
    expect(await evidenceRequestsFor(page, "C3")).toHaveLength(1);
  });

  test("?ai=pending keeps the finished steps behind the details, with no tabs", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "ai=pending");

    const investigation: Locator = investigationCard(page);
    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Preparing report…",
      { timeout: 30000 },
    );
    const details: Locator = investigationDetails(page);
    const toggle: Locator = detailsToggle(page);
    // No report means no evidence, so the section is named for its steps.
    await expect(toggle).toHaveAccessibleName("Investigation activity");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(
      namedList(details, "Investigation usage").getByRole("listitem"),
    ).toHaveText(["10 telemetry queries", "11 steps", READ_ONLY]);
    await expectAbove(
      investigation.getByText("Preparing the final report"),
      details,
      "notice before details",
    );

    await openInvestigationDetails(page);
    // One panel needs no tabs.
    await expect(
      details.getByRole("tablist", { includeHidden: true }),
    ).toHaveCount(0);
    await expect(
      details.getByRole("tabpanel", { includeHidden: true }),
    ).toHaveCount(0);
    await expect(evidenceList(page)).toHaveCount(0);
    await expect(details).toContainText("Starting investigation");
    await expect(details).toContainText("Reading trace");
    await expect(details).not.toContainText("earlier step");
    // The model is only named next to a report.
    await expect(
      namedList(details, "Model and tokens").getByRole("listitem"),
    ).toHaveText(["48,212 tokens"]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Evidence checked
 * ---------------------------------------------------------------------------
 */

interface EvidenceCase {
  citationId: string;
  // What the rows render as, for the test title.
  kind: string;
  label: string;
  description: string;
  rowCount: string;
  query: ReadonlyArray<LabelledValue>;
  openIn?: { name: string; href: string } | undefined;
  isPinned: boolean;
  expectRows: (details: Locator) => Promise<void>;
}

/*
 * When each query ran, in the browser's zone, UTC (#8475). How long it took
 * is read as a raw string, its number held to its unit (#8302, #8689).
 */
const RAN_AT: LabelledValue = { label: "Ran at", value: "Sep 14, 6:01 PM UTC" };

const INCIDENT_EVIDENCE: ReadonlyArray<EvidenceCase> = [
  {
    citationId: "C1",
    kind: "an incident list",
    label: 'Incident search "checkout latency" (3 found)',
    description: "Searched past incidents · Sep 14, 6:01 PM UTC",
    rowCount: "3 rows",
    query: [
      { label: "Search", value: "“checkout latency”" },
      {
        label: "Time window",
        value: `Created within the last ${withUnit(90, "days")}`,
      },
      { label: "Limit", value: "10" },
      RAN_AT,
      { label: "Took", value: withUnit(412, "ms") },
      { label: "Tool", value: "search_incidents" },
    ],
    // The whole list: no filter its reader last set there narrows it.
    openIn: {
      name: "Open in Incidents",
      href: `${DASHBOARD}/incidents?filters=none`,
    },
    isPinned: false,
    expectRows: async (details: Locator): Promise<void> => {
      await expect(details).toContainText('Incident search "checkout latency"');
      await expect(
        details.getByRole("button", { name: /^#\d+ · / }),
      ).toHaveCount(3);
      await expect(
        details.getByRole("button", { name: /^#\d+ · / }).first(),
      ).toContainText("#1036 · Checkout API p95 latency above 2s");
      await expect(details).toContainText("Created 12 days ago");
    },
  },
  {
    citationId: "C2",
    kind: "a time series chart",
    label: "P95(http.server.request.duration), Sep 14, 5:00 PM – 6:20 PM",
    description: "Queried a metric · Sep 14, 6:01 PM UTC",
    rowCount: "80 rows",
    query: [
      { label: "Time window", value: "Sep 14, 5:00 PM – 6:20 PM UTC" },
      { label: "Metric", value: "http.server.request.duration" },
      { label: "Aggregation", value: "P95" },
      { label: "Entity", value: "75000000…" },
      RAN_AT,
      { label: "Took", value: withUnit(1.2, "s") },
      { label: "Tool", value: "query_metrics" },
    ],
    openIn: { name: "Open in Metrics", href: `${DASHBOARD}/metrics` },
    isPinned: true,
    expectRows: async (details: Locator): Promise<void> => {
      await expect(details).toContainText(
        "p95 request duration — checkout-api",
      );
      const chart: Locator = details.getByRole("application");
      await expect(chart).toBeVisible();
      /*
       * The axis writes its values as the dashboards do, each on one line:
       * "2,600 ms" did not fit its 64 px and was drawn as "2,600" over
       * "ms" (Ask AI's UI review, #5349). It steps half a second a tick,
       * with the figures that step needs (#10117): recharts' own steps
       * read "650 ms", "1.3 s", "1.95 s", "2.6 s".
       */
      await expect(chart).toContainText("500 ms");
      await expect(chart).toContainText("1.0 s");
      await expect(chart).toContainText("2.5 s");
    },
  },
  {
    citationId: "C3",
    kind: "a table",
    label: "Logs Sep 14, 5:45 PM – 6:15 PM (50 shown)",
    description: "Searched logs · Sep 14, 6:01 PM UTC",
    rowCount: "50 rows",
    query: [
      { label: "Time window", value: "Sep 14, 5:45 PM – 6:15 PM UTC" },
      { label: "Search", value: "“pool”" },
      { label: "Service", value: "75000000…" },
      { label: "Limit", value: "50" },
      RAN_AT,
      { label: "Took", value: withUnit(864, "ms") },
      { label: "Tool", value: "search_logs" },
    ],
    openIn: { name: "Open in Logs", href: `${DASHBOARD}/logs` },
    isPinned: true,
    expectRows: async (details: Locator): Promise<void> => {
      await expect(
        details.getByText("The result was long, so only part of it is shown."),
      ).toBeVisible();
      const table: Locator = details.getByRole("table");
      await expect(table.getByRole("columnheader")).toHaveText([
        "Time",
        "Severity",
        "Message",
        "Trace",
      ]);
      await expect(table.locator("tbody tr")).toHaveCount(5);
      await expect(table).toContainText(
        "db pool at capacity: 10/10 connections in use, 14 waiting",
      );
    },
  },
  {
    citationId: "C5",
    kind: "plain text",
    label: "Changes Sep 13, 6:02 PM → Sep 14, 6:02 PM (3 events)",
    description: "Checked recent changes · Sep 14, 6:01 PM UTC",
    rowCount: "3 rows",
    query: [
      { label: "Time window", value: "Sep 13, 6:02 PM – Sep 14, 6:02 PM UTC" },
      { label: "Limit per source", value: "20" },
      RAN_AT,
      { label: "Took", value: withUnit(522, "ms") },
      { label: "Tool", value: "recent_changes" },
    ],
    isPinned: true,
    expectRows: async (details: Locator): Promise<void> => {
      const text: Locator = details.locator("pre");
      await expect(text).toBeVisible();
      await expect(text).toHaveClass(/max-h-80/);
      await expect(text).toContainText(
        "monitor status change      Orders DB connection pool: Operational → Degraded",
      );
    },
  },
  {
    citationId: "C7",
    kind: "a trace waterfall",
    label: "Trace 5c1e0b7a9d2f4e6b8a3c1d5e7f9b2a4c (38 spans)",
    description: "Opened a trace · Sep 14, 6:01 PM UTC",
    rowCount: "38 rows",
    query: [
      { label: "Trace", value: "5c1e0b7a…" },
      RAN_AT,
      { label: "Took", value: withUnit(640, "ms") },
      { label: "Tool", value: "get_trace" },
    ],
    openIn: {
      name: "Open in Trace",
      href: `${DASHBOARD}/traces/view/5c1e0b7a9d2f4e6b8a3c1d5e7f9b2a4c`,
    },
    isPinned: true,
    expectRows: async (details: Locator): Promise<void> => {
      await expect(details).toContainText(
        "Trace 5c1e0b7a…2a4c — POST /api/checkout",
      );
      /*
       * Its duration as formatMilliseconds writes it (9c6f55c0ee0): grouped,
       * and held to its unit (#8302). A title is matched as written.
       */
      await expect(
        details.getByTitle(`pg.pool.connect · ${withUnit("1,940", "ms")}`),
      ).toBeVisible();
      await expect(details.getByTitle("Span recorded an error")).toHaveCount(2);
      await expect(details).toContainText("1,940 ms");
    },
  },
  {
    citationId: "C8",
    kind: "no rows with the server's explanation",
    label: "Top exceptions, last 1h (0 found)",
    description: "Listed top exceptions · Sep 14, 6:01 PM UTC",
    rowCount: "No rows",
    query: [
      {
        label: "Time window",
        value: `Last seen within the last ${withUnit(1, "hour")}`,
      },
      { label: "Include resolved", value: "No" },
      { label: "Limit", value: "10" },
      RAN_AT,
      { label: "Took", value: withUnit(288, "ms") },
      { label: "Tool", value: "top_exceptions" },
    ],
    openIn: {
      name: "Open in Exceptions",
      href: `${DASHBOARD}/exceptions/unresolved`,
    },
    isPinned: false,
    expectRows: async (details: Locator): Promise<void> => {
      await expect(details.getByText("No rows returned.")).toBeVisible();
      await expect(
        details.getByText(
          "No unresolved exception groups were seen in the last 1 hour for checkout-api or orders-db.",
        ),
      ).toBeVisible();
      await expect(details.locator("pre")).toHaveCount(0);
      await expect(details.getByRole("table")).toHaveCount(0);
    },
  },
  {
    citationId: "C10",
    kind: "a timeline table",
    label: "Incident #1042 timeline (1 entry)",
    description: "Read an incident timeline · Sep 14, 6:01 PM UTC",
    rowCount: "1 row",
    query: [
      { label: "Incident", value: "20000000…" },
      { label: "Limit", value: "50" },
      RAN_AT,
      { label: "Took", value: withUnit(204, "ms") },
      { label: "Tool", value: "get_incident_timeline" },
    ],
    openIn: { name: "Open in Incident", href: INCIDENT_PATH },
    isPinned: false,
    expectRows: async (details: Locator): Promise<void> => {
      const table: Locator = details.getByRole("table");
      await expect(table.getByRole("columnheader")).toHaveText([
        "At",
        "State",
        "By",
      ]);
      await expect(table.locator("tbody tr")).toHaveCount(1);
      await expect(table).toContainText("eu-west-1 probe");
    },
  },
];

test.describe("evidence checked", () => {
  test("lists every query in citation order with plain-language rows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    /*
     * The details section frames the list: its Evidence tab carries the name
     * and the count, the panel the description, and the list is a named list
     * rather than a second landmark inside that section.
     */
    const list: Locator = await openEvidence(page);
    await expect(detailsTab(page, "Evidence")).toHaveAccessibleName(
      "Evidence checked 10",
    );
    await expect(detailsPanel(page, "Evidence")).toContainText(
      "Every query OneUptime AI ran. Expand one to see what it asked and the rows it returned.",
    );
    await expect(
      page.getByRole("region", { name: "Evidence checked" }),
    ).toHaveCount(0);
    await expect(list.getByRole("heading")).toHaveCount(0);
    await expect(list.locator(":scope > li")).toHaveCount(10);
    await expect(list.locator("li[data-citation-id]")).toHaveCount(10);
    expect(
      await list
        .locator("li[data-citation-id]")
        .evaluateAll((rows: Array<Element>): Array<string> => {
          return rows.map((row: Element): string => {
            return row.getAttribute("data-citation-id") || "";
          });
        }),
    ).toEqual(["C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9", "C10"]);

    for (const evidence of INCIDENT_EVIDENCE) {
      const row: Locator = evidenceRow(page, evidence.citationId);
      const toggle: Locator = evidenceToggle(row);
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
      await expect(toggle).toContainText(evidence.label);
      await expect(toggle).toContainText(evidence.description);
      await expect(toggle).toContainText(evidence.rowCount);
      await expect(evidenceDetails(row)).toBeHidden();
    }

    // Local times in the row; the raw ISO label only in its tooltip.
    const c3: Locator = evidenceToggle(evidenceRow(page, "C3"));
    await expect(c3).not.toContainText("2026-09-14T");
    await expect(
      c3.getByTitle(
        "Logs 2026-09-14T17:45:00.000Z – 2026-09-14T18:15:00.000Z (50 shown)",
        { exact: true },
      ),
    ).toBeVisible();

    // A query with no rows gets the muted badge.
    await expect(
      evidenceToggle(evidenceRow(page, "C8")).getByText("C8", { exact: true }),
    ).toHaveClass(/bg-gray-200/);
    await expect(
      evidenceToggle(evidenceRow(page, "C1")).getByText("C1", { exact: true }),
    ).toHaveClass(/bg-gray-900/);

    // Opening the details fetches nothing; only opening a row does.
    expect(await apiRequestsTo(page, "/ai-investigation/evidence")).toEqual([]);
  });

  for (const evidence of INCIDENT_EVIDENCE) {
    test(`${evidence.citationId} shows what was queried and ${evidence.kind}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openAiReady(page, INCIDENT_PAGE);

      const details: Locator = await expandEvidence(page, evidence.citationId);
      await expect(details).toHaveAttribute(
        "aria-label",
        `${evidence.label} details`,
      );
      await expect(
        details.getByRole("heading", { name: "What was queried" }),
      ).toBeVisible();
      expect(await definitionPairs(details)).toEqual(evidence.query);

      if (evidence.openIn) {
        await expect(
          details.getByRole("link", {
            name: evidence.openIn.name,
            exact: true,
          }),
        ).toHaveAttribute("href", evidence.openIn.href);
      } else {
        await expect(
          details.getByRole("link", { name: /^Open in / }),
        ).toHaveCount(0);
      }

      await expectRowsLoaded(details);
      await evidence.expectRows(details);
      if (evidence.isPinned) {
        await expect(details).toContainText(
          "Re-run with your permissions over the same time window the AI used.",
        );
      } else {
        await expect(details).toContainText(
          "Shows current data with your permissions — it may differ from what the AI saw at Sep 14, 6:01 PM UTC.",
        );
      }

      const requests: Array<RecordedApiRequest> = await evidenceRequestsFor(
        page,
        evidence.citationId,
      );
      expect(requests).toHaveLength(1);
      expect(requests[0]?.body).toEqual({
        subjectType: "incident",
        subjectId: INCIDENT_ID,
        investigationRunId: INCIDENT_RUN_ID,
        citationId: evidence.citationId,
      });
    });
  }

  test("a query that cannot be re-run shows its arguments and never requests rows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const details: Locator = await expandEvidence(page, "C4");
    expect(await definitionPairs(details)).toEqual([
      { label: "Looked up", value: "Service" },
      { label: "Search", value: "“checkout”" },
      RAN_AT,
      { label: "Took", value: withUnit(96, "ms") },
      { label: "Tool", value: "lookup_context" },
    ]);
    await expect(details).toContainText(
      "This query can't be re-run from the dashboard, so its rows aren't available here.",
    );
    await expect(details.getByRole("group", { name: "Rows" })).toHaveCount(0);
    await expect(details.getByRole("link")).toHaveCount(0);
    expect(await apiRequestsTo(page, "/ai-investigation/evidence")).toEqual([]);
  });

  test("an incident row inside the evidence opens that incident", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    const details: Locator = await expandEvidence(page, "C1");
    await expectRowsLoaded(details);
    await details
      .getByRole("button", {
        name: /^#1017 · Checkout API p95 latency above 2s/,
      })
      .click();
    await expect(page).toHaveURL(new RegExp(`${incidentPath(1017)}$`));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      "#1017 Checkout API p95 latency above 2s",
    );
    await expectHeroDuration(hero(page), `Lasted ${withUnit(38, "minutes")}`);
  });

  test("?fail=evidence shows the error and Try again requests the rows again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "fail=evidence");

    const details: Locator = await expandEvidence(page, "C2");
    const message: string =
      "The evidence query could not be re-run: the telemetry store rejected the time range.";
    await expect(details.getByText("Could not load these rows")).toBeVisible();
    await expect(details).toContainText(message);
    expect(await evidenceRequestsFor(page, "C2")).toHaveLength(1);

    // The query description stays usable next to the error.
    await expect(
      details.getByRole("link", { name: "Open in Metrics" }),
    ).toBeVisible();

    await details.getByRole("button", { name: "Try again" }).click();
    await expect
      .poll(async (): Promise<number> => {
        return (await evidenceRequestsFor(page, "C2")).length;
      })
      .toBe(2);
    await expect(details.getByText("Could not load these rows")).toBeVisible();
    await expect(
      details.getByRole("button", { name: "Try again" }),
    ).toBeVisible();
    // Keyboard focus never falls back to the page.
    await expect
      .poll(async (): Promise<string | null> => {
        return page.evaluate((): string | null => {
          return (
            document.activeElement
              ?.closest("li[data-citation-id]")
              ?.getAttribute("data-citation-id") || null
          );
        });
      })
      .toBe("C2");
    expect(
      await apiRequestsTo(page, "/ai-investigation/evidence"),
    ).toHaveLength(2);
  });

  test("the alert evidence renders alert and exception lists", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, ALERT_PAGE);

    const alerts: Locator = await expandEvidence(page, "C1");
    await expectRowsLoaded(alerts);
    await expect(
      alerts.getByRole("button", {
        name: /^#298 · Payment webhook 5xx rate above 5%/,
      }),
    ).toBeVisible();
    await expect(
      alerts.getByRole("link", { name: "Open in Alerts" }),
    ).toHaveAttribute("href", `${DASHBOARD}/alerts?filters=none`);

    const exceptions: Locator = await expandEvidence(page, "C8");
    await expectRowsLoaded(exceptions);
    await expect(exceptions).toContainText("LedgerTimeoutError");
    await expect(exceptions).toContainText(
      "ledger write timed out after 1000ms",
    );
    await expect(exceptions).toContainText("318×");
    await expect(exceptions).toContainText("UpstreamResponseError");

    const timeline: Locator = await expandEvidence(page, "C10");
    await expect(
      timeline.getByRole("link", { name: "Open in Alert", exact: true }),
    ).toHaveAttribute("href", ALERT_PATH);

    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/evidence",
    );
    expect(
      requests.map((request: RecordedApiRequest): Record<string, unknown> => {
        return request.body;
      }),
    ).toEqual(
      ["C1", "C8", "C10"].map((citationId: string): Record<string, unknown> => {
        return {
          subjectType: "alert",
          subjectId: ALERT_ID,
          investigationRunId: ALERT_RUN_ID,
          citationId,
        };
      }),
    );
  });

  test("?ai=legacy shows the report's own evidence list without rows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "ai=legacy");

    const payload: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/incident",
      { incidentId: INCIDENT_ID },
    );
    expect(payload.data?.["analysisMarkdown"]).toContain(
      "**Evidence checked**",
    );
    expect(Object.keys(payload.data || {})).not.toContain("evidence");
    expect(Object.keys(payload.data || {})).not.toContain("references");

    const list: Locator = await openEvidence(page);
    const panel: Locator = detailsPanel(page, "Evidence");
    await expect(panel).toContainText(
      "Every query OneUptime AI ran while investigating.",
    );
    await expect(panel).not.toContainText("Expand one");
    await expect(detailsTab(page, "Evidence")).toHaveAccessibleName(
      "Evidence checked 10",
    );
    await expect(list.locator("li[data-citation-id]")).toHaveCount(10);
    await expect(list.getByRole("button")).toHaveCount(0);
    await expect(evidenceRow(page, "C1")).toContainText(
      'Incident search "checkout latency" (3 found)',
    );
    await expect(evidenceRow(page, "C1")).toContainText("3 rows");
    await expect(evidenceRow(page, "C2")).toContainText(
      "P95(http.server.request.duration), Sep 14, 5:00 PM – 6:20 PM",
    );
    await expect(evidenceRow(page, "C8")).toContainText("No rows");
    await expect(evidenceRow(page, "C10")).toContainText(
      "Incident #1042 timeline (1 entry)",
    );

    // Without resolved references the numbers stay plain text.
    const summary: Locator = summarySection(page);
    await expect(summary).toContainText("#1017, #1029 and #1036");
    await expect(
      investigationCard(page).locator("a[href]").filter({ hasText: /^#10/ }),
    ).toHaveCount(0);

    /*
     * Chips still reveal the legacy row, from collapsed details too, and
     * nothing is re-run. A legacy row has no toggle, so the row itself takes
     * keyboard focus.
     */
    await detailsToggle(page).click();
    await expect(detailsToggle(page)).toHaveAttribute("aria-expanded", "false");
    await expect(list).toBeHidden();
    await citationChip(summary, "C3").click();
    await expect(detailsToggle(page)).toHaveAttribute("aria-expanded", "true");
    await expect(evidenceRow(page, "C3")).toHaveAttribute(
      "data-highlighted",
      "true",
    );
    await expect(evidenceRow(page, "C3")).toBeInViewport();
    await expect(evidenceRow(page, "C3")).toBeFocused();
    expect(await apiRequestsTo(page, "/ai-investigation/evidence")).toEqual([]);
  });

  test("the fixture serves structured evidence and rows per citation", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai");

    const report: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/incident",
      { incidentId: INCIDENT_ID },
    );
    expect(report.status).toBe(200);
    const evidence: Array<Record<string, unknown>> = report.data?.[
      "evidence"
    ] as Array<Record<string, unknown>>;
    expect(
      evidence.map((item: Record<string, unknown>) => {
        return item["citationId"];
      }),
    ).toEqual(["C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9", "C10"]);
    expect(
      (report.data?.["references"] as Array<Record<string, unknown>>).map(
        (item: Record<string, unknown>) => {
          return item["displayNumber"];
        },
      ),
    ).toEqual(["#1017", "#1029", "#1036"]);

    const incidentList: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/evidence",
      { subjectType: "incident", subjectId: INCIDENT_ID, citationId: "C1" },
    );
    expect(incidentList.data?.["widget"]).toMatchObject({
      type: "IncidentList",
      citationId: "C1",
    });

    const text: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/evidence",
      { subjectType: "incident", subjectId: INCIDENT_ID, citationId: "C5" },
    );
    expect(text.data?.["text"]).toContain("monitor status change");

    const empty: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/evidence",
      { subjectType: "incident", subjectId: INCIDENT_ID, citationId: "C8" },
    );
    expect(empty.data?.["rowCount"]).toBe(0);
    expect(empty.data?.["widget"]).toBeUndefined();
    expect(empty.data?.["text"]).toContain("No unresolved exception groups");

    const notRerunnable: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/evidence",
      { subjectType: "incident", subjectId: INCIDENT_ID, citationId: "C4" },
    );
    expect(notRerunnable.status).toBe(400);
  });

  test("?fail=evidence makes the evidence endpoint refuse", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "fail=evidence");
    const refused: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/ai-investigation/evidence",
      { subjectType: "incident", subjectId: INCIDENT_ID, citationId: "C2" },
    );
    expect(refused.status).toBe(400);
    expect(refused.message).toContain("could not be re-run");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Investigation lifecycle states
 * ---------------------------------------------------------------------------
 */

interface InvestigationStateCase {
  ai: string;
  badge: string;
  bodyTexts: ReadonlyArray<string>;
  // The notice in the event header, if this state earns one.
  headerText?: string | undefined;
  /*
   * The usage list inside the "Investigation activity" section. Only a run
   * that has stopped gets one: a queued run's counts are all zero, and "ran
   * 0 queries" under "waiting for a worker" would report on work that has
   * not begun.
   */
  usage?: ReadonlyArray<string> | undefined;
  // A finished run keeps its steps behind the collapsed details.
  hasDetails: boolean;
}

const INVESTIGATION_STATES: ReadonlyArray<InvestigationStateCase> = [
  {
    ai: "running",
    badge: "Investigating…",
    bodyTexts: [
      "OneUptime AI is investigating",
      "Reading this project's own telemetry and narrating every step.",
    ],
    headerText: "AI is investigating",
    hasDetails: false,
  },
  {
    ai: "queued",
    badge: "Queued",
    bodyTexts: [
      "OneUptime AI is investigating",
      "Waiting for a worker to pick this up.",
    ],
    headerText: "AI investigation queued",
    hasDetails: false,
  },
  {
    ai: "failed",
    badge: "Did not finish",
    bodyTexts: [
      "The investigation stopped before it could report.",
      "The LLM provider returned 529 Overloaded three times; the investigation stopped after 4 of 12 planned tool calls.",
      "What the investigation got through",
    ],
    // The framed steps end with what the run spent before it stopped.
    usage: ["4 telemetry queries", "12,840 tokens", READ_ONLY],
    hasDetails: false,
  },
  {
    ai: "pending",
    badge: "Preparing report…",
    bodyTexts: [
      "Preparing the final report",
      "The investigation is complete. OneUptime AI is organizing the findings and evidence.",
    ],
    usage: ["10 telemetry queries", "11 steps", READ_ONLY],
    hasDetails: true,
  },
];

test.describe("investigation states", () => {
  for (const scenario of INVESTIGATION_STATES) {
    test(`?ai=${scenario.ai} renders the ${scenario.ai} run`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openOnTab(page, INCIDENT_PATH, "telemetry-ai", `ai=${scenario.ai}`);

      const investigation: Locator = investigationCard(page);
      await expect(stepPillWords(investigation, "investigation")).toHaveText(
        scenario.badge,
        { timeout: 30000 },
      );
      for (const text of scenario.bodyTexts) {
        await expect(investigation).toContainText(text);
      }
      // No report yet: no summary, report or evidence sections.
      await expect(summarySection(page)).toHaveCount(0);
      await expect(reportSection(page)).toHaveCount(0);
      await expect(evidenceList(page)).toHaveCount(0);
      // Nor a rating: there is nothing to judge, even once the run completes.
      await expect(investigation.getByText(VERDICT_QUESTION)).toHaveCount(0);
      await expect(
        investigation.getByRole("button", { name: "Confirmed" }),
      ).toHaveCount(0);
      await expect(
        investigation.getByRole("button", { name: "Rejected" }),
      ).toHaveCount(0);

      if (scenario.usage) {
        const activity: Locator = investigation.getByRole("region", {
          name: "Investigation activity",
          exact: true,
        });
        await expect(
          namedList(activity, "Investigation usage").getByRole("listitem"),
        ).toHaveText(scenario.usage);
      } else {
        await expect(
          namedList(investigation, "Investigation usage"),
        ).toHaveCount(0);
      }
      await expect(investigationDetails(page)).toHaveCount(
        scenario.hasDetails ? 1 : 0,
      );

      if (scenario.headerText) {
        await expect(hero(page)).toContainText(scenario.headerText);
        await hero(page)
          .getByRole("button", {
            name: "View live AI investigation progress",
          })
          .click();
        await expect(page.locator("#ai-investigation")).toBeFocused();
      } else {
        await expect(
          hero(page).getByRole("button", { name: "View full report" }),
        ).toHaveCount(0);
        await expect(hero(page)).not.toContainText("AI is investigating");
      }
    });
  }

  /*
   * With no run the slot keeps the same card, header and pill a run gets,
   * and says why nothing was investigated instead of a report. The
   * conversation closes that card too (see "one AI card" below).
   */
  test("?ai=none explains the missing run in the same card, with no header notice", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "ai=none");

    const investigation: Locator = investigationCard(page);
    await expect(investigation).toHaveCount(1);
    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Not investigated",
      { timeout: 30000 },
    );
    await expect(
      investigation.getByRole("heading", {
        level: 3,
        name: "No investigation has been recorded",
      }),
    ).toBeVisible();
    await expect(
      investigation.getByRole("heading", { level: 3, name: "What you can do" }),
    ).toBeVisible();
    await expect(
      investigation.getByRole("link", { name: "Review incident AI settings" }),
    ).toBeVisible();
    // Nothing a run would show: no report, details or rating.
    await expect(summarySection(page)).toHaveCount(0);
    await expect(reportSection(page)).toHaveCount(0);
    await expect(investigationDetails(page)).toHaveCount(0);
    await expect(investigation.getByText(VERDICT_QUESTION)).toHaveCount(0);
    await expect(
      hero(page).getByRole("button", { name: "View full report" }),
    ).toHaveCount(0);

    await selectOverviewTab(page, "Overview & Timeline");
    await expect(card(page, "Incident Feed")).toBeVisible({ timeout: 30000 });
    await expect(
      page.getByText("Rolling checkout-api back").first(),
    ).toBeVisible();
    await expect(
      card(page, "Incident Feed").getByText(
        "OneUptime AI posted a root cause analysis",
      ),
    ).toHaveCount(0);
  });
});

/*
 * ---------------------------------------------------------------------------
 * A run that did not finish, and one between attempts (issues #6437, #6438)
 * ---------------------------------------------------------------------------
 */

/*
 * A customer's AI run failed with its provider's own error and nothing to
 * press, and its steps went on spinning after it had died. The card now
 * says why in words to act on, takes whoever may make the fix to the
 * settings page it is made on, and offers Try again to whoever may start
 * the run again. A run waiting between attempts says when it tries again,
 * and nothing on it moves until then.
 */
const FAILED_CAUSE: string =
  "The LLM provider could not be reached, or was too busy to answer.";
const FAILED_FIX: string =
  "Check that the LLM provider is up and that OneUptime can reach it, then try again.";
/*
 * The fixture's refusal of Try again (?fail=investigation-try-again), the
 * role named as the role picker draws it (#8520).
 */
const TRY_AGAIN_REFUSAL: string =
  "OneUptime AI is switched off for this project. A Project Owner or someone with Manage Billing can turn it on in Project Settings > AI > AI Features.";
// ?ai=retrying tries again two minutes after the pinned clock.
const RETRY_TIME: string = "(6:22 PM|18:22)";

function failureNotice(page: Page): Locator {
  return investigationStep(page).getByTestId("investigation-error");
}

// The Persian card's Try again, and the start of its AI-off refusal (#7359).
const PERSIAN_TRY_AGAIN: string = "تلاش دوباره";
const PERSIAN_AI_OFF_START: string = "OneUptime AI برای این پروژه خاموش است.";
// Investigate now on the Arabic card, and its daily-limit refusal (#7359).
const ARABIC_INVESTIGATE_NOW: string = "التحقيق الآن";
const ARABIC_DAILY_LIMIT_START: string =
  "بلغ المشروع حده اليومي للذكاء الاصطناعي.";

/*
 * How a line's first words sit: the line's direction, and whether they
 * start at its right edge, where a line read from the right starts. They
 * are its text's first characters.
 */
async function firstWordsPlace(
  line: Locator,
  firstWords: string,
): Promise<{ direction: string; startsAtTheRight: boolean }> {
  return await line.evaluate(
    (
      element: Element,
      words: string,
    ): { direction: string; startsAtTheRight: boolean } => {
      const text: Text = element.firstChild as Text;
      const range: Range = document.createRange();
      range.setStart(text, 0);
      range.setEnd(text, words.length);
      const wordsBox: DOMRect = range.getBoundingClientRect();
      const lineBox: DOMRect = element.getBoundingClientRect();
      return {
        direction: getComputedStyle(element).direction,
        startsAtTheRight: lineBox.right - wordsBox.right < 2,
      };
    },
    firstWords,
  );
}

function tryAgainButton(page: Page): Locator {
  return failureNotice(page).getByRole("button", { name: "Try again" });
}

test.describe("a run that did not finish (issues #6437, #6438)", () => {
  test("?ai=failed says why in words to act on, with Try again and the page the fix is made on", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "ai=failed");

    const notice: Locator = failureNotice(page);
    await expect(notice).toBeVisible({ timeout: 30000 });
    await expect(
      notice.getByText("The investigation stopped before it could report.", {
        exact: true,
      }),
    ).toBeVisible();
    await expect(notice.getByTestId("investigation-error-cause")).toHaveText(
      FAILED_CAUSE,
    );
    await expect(notice.getByTestId("investigation-error-fix")).toHaveText(
      FAILED_FIX,
    );

    // The ways forward, in one row: Try again, the settings, Details.
    const actions: Locator = notice.getByTestId("investigation-error-actions");
    await expect(tryAgainButton(page)).toBeEnabled();
    const settings: Locator = actions.getByRole("link", {
      name: "Open LLM Providers",
    });
    await expect(settings).toHaveAttribute(
      "href",
      `${DASHBOARD}/settings/llm-providers`,
    );
    const details: Locator = actions.getByRole("button", { name: "Details" });
    await expect(details).toHaveAttribute("aria-expanded", "false");
    const [tryAgainBox, settingsBox, detailsBox] = await documentBoxes(page, [
      tryAgainButton(page),
      settings,
      details,
    ]);
    // One row, read left to right, their middles on one line.
    expect(tryAgainBox!.x + tryAgainBox!.width).toBeLessThan(settingsBox!.x);
    expect(settingsBox!.x + settingsBox!.width).toBeLessThan(detailsBox!.x);
    for (const box of [settingsBox!, detailsBox!]) {
      expect(
        Math.abs(
          box.y + box.height / 2 - (tryAgainBox!.y + tryAgainBox!.height / 2),
        ),
      ).toBeLessThan(4);
    }

    // The provider's own words wait under Details.
    await details.click();
    await expect(notice.getByTestId("investigation-error-details")).toHaveText(
      "The LLM provider returned 529 Overloaded three times; the investigation stopped after 4 of 12 planned tool calls.",
    );

    /*
     * The step it stopped on was never followed by another way: it says it
     * failed, rather than promising a retry that never came - and nothing
     * spins on a run that is over.
     */
    const steps: Locator =
      investigationStep(page).getByTestId("activity-step-text");
    await expect(steps.last()).toHaveText("Checking recent changes · failed");
    await expect(investigationStep(page)).not.toContainText(
      "retrying differently",
    );
    await expect(
      investigationStep(page).locator("[class*='animate-']"),
    ).toHaveCount(0);

    await screenshotElement(
      investigationStep(page),
      "investigation-did-not-finish",
    );
  });

  test("Try again starts it again, once, for this incident, and the card turns to the new run", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "ai=failed");
    await expect(tryAgainButton(page)).toBeEnabled({ timeout: 30000 });

    await tryAgainButton(page).click();

    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Queued", { timeout: 30000 });
    await expect(failureNotice(page)).toHaveCount(0);

    const started: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/try-again",
    );
    expect(started).toHaveLength(1);
    expect(started[0]!.method).toBe("POST");
    expect(started[0]!.body).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID,
    });
  });

  test("a refusal says why in the server's words, on a line of its own under the row, and the button stays", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=failed&fail=investigation-try-again",
    );
    await expect(tryAgainButton(page)).toBeEnabled({ timeout: 30000 });

    await tryAgainButton(page).click();

    const refusal: Locator = failureNotice(page).getByRole("alert");
    await expect(refusal).toHaveText(TRY_AGAIN_REFUSAL);
    await expect(refusal).toHaveAttribute(
      "data-testid",
      "investigation-error-try-again-error",
    );
    await expect(tryAgainButton(page)).toBeEnabled();
    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Did not finish");

    /*
     * It came between Try again and the rest of the row, pushing them onto
     * a line of their own: now the row stays whole, and the refusal is the
     * line under it.
     */
    const actions: Locator = failureNotice(page).getByTestId(
      "investigation-error-actions",
    );
    const [tryAgainBox, settingsBox, detailsBox, refusalBox] =
      await documentBoxes(page, [
        tryAgainButton(page),
        actions.getByRole("link", { name: "Open LLM Providers" }),
        actions.getByRole("button", { name: "Details" }),
        refusal,
      ]);
    for (const box of [settingsBox!, detailsBox!]) {
      expect(
        Math.abs(
          box.y + box.height / 2 - (tryAgainBox!.y + tryAgainBox!.height / 2),
        ),
      ).toBeLessThan(4);
    }
    for (const box of [tryAgainBox!, settingsBox!, detailsBox!]) {
      expect(box.y + box.height).toBeLessThanOrEqual(refusalBox!.y + 1);
    }

    await screenshotElement(
      investigationStep(page),
      "investigation-try-again-refused",
    );
  });

  /*
   * #7359: a refusal the Dashboard words reads as the page does, even when
   * it starts with a name in Latin letters. Persian says "OneUptime AI"
   * first: laid out by that first letter (dir="auto"), the sentence ran
   * from the left on a page read from the right, its words out of order.
   */
  test("a refusal in Persian reads right to left, though it starts with OneUptime AI (?lang=fa&dir=auto)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=failed&fail=investigation-try-again&lang=fa&dir=auto",
    );
    const button: Locator = failureNotice(page).getByRole("button", {
      name: PERSIAN_TRY_AGAIN,
    });
    await expect(button).toBeEnabled({ timeout: 30000 });

    await button.click();

    const refusal: Locator = failureNotice(page).getByRole("alert");
    await expect(refusal).toHaveAttribute(
      "data-testid",
      "investigation-error-try-again-error",
    );
    await expect(refusal).toContainText(PERSIAN_AI_OFF_START);
    await expect(refusal).not.toContainText("switched off");
    expect(await firstWordsPlace(refusal, "OneUptime AI")).toEqual({
      direction: "rtl",
      startsAtTheRight: true,
    });
    await screenshotElement(
      investigationStep(page),
      "investigation-try-again-refused-fa",
    );
  });

  test("?ai=failed-viewer: someone who may not start it again reads why, with no Try again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "ai=failed-viewer");

    await expect(failureNotice(page)).toBeVisible({ timeout: 30000 });
    await expect(
      failureNotice(page).getByTestId("investigation-error-cause"),
    ).toHaveText(FAILED_CAUSE);
    await expect(tryAgainButton(page)).toHaveCount(0);
    await expect(
      failureNotice(page).getByRole("button", { name: "Details" }),
    ).toBeVisible();
  });

  test("?ai=retrying says when it tries again; it is no failure, and nothing on it moves", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "ai=retrying");

    const step: Locator = investigationStep(page);
    await expect(stepPillWords(step, "investigation")).toHaveText(
      "Trying again soon",
      { timeout: 30000 },
    );
    // A wait, drawn as one: the calm clock, not the pulse of a run at work.
    await expect(stepPill(step, "investigation")).toHaveAttribute(
      "data-indicator",
      "waiting",
    );
    // Nothing is investigating between attempts: the heading says what is next.
    await expect(
      step.getByRole("heading", {
        level: 3,
        name: "OneUptime AI will try again",
      }),
    ).toBeVisible();
    await expect(step).not.toContainText("OneUptime AI is investigating");
    await expect(step).toContainText(
      new RegExp(
        `The last attempt did not finish\\. OneUptime tries again at ${RETRY_TIME}; its steps so far are below\\.`,
      ),
    );
    await expect(step.getByTestId("activity-attempt-end")).toHaveText(
      new RegExp(
        `^Did not finish: The LLM provider did not answer within 120${NO_BREAK_SPACE}seconds\\. Trying again at ${RETRY_TIME}\\.$`,
      ),
    );
    // The model call that ran out of time failed; nothing promises a retry.
    await expect(
      step.getByTestId("activity-step-text").filter({ hasText: "Thinking" }),
    ).toHaveText(["Thinking · failed"]);

    // Nothing to press, and nothing moves until its time.
    await expect(failureNotice(page)).toHaveCount(0);
    await expect(step.getByRole("button", { name: "Try again" })).toHaveCount(
      0,
    );
    await expect(step.locator("[class*='animate-']")).toHaveCount(0);

    await screenshotElement(step, "investigation-trying-again-soon");
  });
});

/*
 * ---------------------------------------------------------------------------
 * An investigation rule's wait (issue #5074)
 * ---------------------------------------------------------------------------
 */

/*
 * While an investigation rule makes OneUptime AI wait, the AI card says when
 * it investigates - eight minutes from the pinned clock, a 10-minute wait -
 * if the record is still open, with a "Waiting" pill rather than "Not
 * investigated". Whoever may change the record can start it at once with
 * Investigate now; everyone else is told who can.
 */
const WAIT_TIME: string = "(6:28 PM|18:28)";
const WAITING_INCIDENT_TITLE: RegExp = new RegExp(
  `^OneUptime AI investigates at ${WAIT_TIME} if this incident is still open$`,
);
const WAITING_ALERT_TITLE: RegExp = new RegExp(
  `^OneUptime AI investigates at ${WAIT_TIME} if this alert is still open$`,
);
const WAITING_INCIDENT_DESCRIPTION: string =
  "An AI rule makes OneUptime AI wait 10 minutes, so incidents resolved by then are not investigated.";
const WAITING_ALERT_DESCRIPTION: string =
  "An AI rule makes OneUptime AI wait 10 minutes, so alerts resolved by then are not investigated.";
// InvestigationRuleWait's refusal when the project's own daily limit is reached.
const DAILY_LIMIT_REFUSAL: string =
  "The project reached its daily AI limit. OneUptime AI starts again at midnight UTC. A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings.";

function waitingBody(page: Page): Locator {
  return investigationCard(page).getByTestId("investigation-waiting");
}

async function openWaiting(
  page: Page,
  pagePath: string,
  query: string = "ai=waiting",
): Promise<Locator> {
  await openOnTab(page, pagePath, "telemetry-ai", query);
  await expect(
    stepPillWords(investigationCard(page), "investigation"),
  ).toHaveText("Waiting", { timeout: 30000 });
  return waitingBody(page);
}

test.describe("an investigation rule's wait (issue #5074)", () => {
  test("?ai=waiting says when OneUptime AI investigates the incident, and why it waits, in the same card", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(page, INCIDENT_PATH);
    const investigation: Locator = investigationCard(page);

    await expect(waiting.getByRole("heading", { level: 3 })).toHaveText(
      WAITING_INCIDENT_TITLE,
    );
    await expect(waiting).toContainText(WAITING_INCIDENT_DESCRIPTION);
    await expect(waiting).toHaveAttribute("aria-live", "polite");

    /*
     * Nothing was skipped: no "Not investigated" pill, and no reason why
     * (exact: the wait's own sentence ends "are not investigated.").
     */
    await expect(
      investigation.getByTestId("investigation-not-started"),
    ).toHaveCount(0);
    await expect(
      investigation.getByText("Not investigated", { exact: true }),
    ).toHaveCount(0);
    // Nothing a run shows yet.
    await expect(summarySection(page)).toHaveCount(0);
    await expect(reportSection(page)).toHaveCount(0);
    await expect(investigationDetails(page)).toHaveCount(0);
    await expect(investigation.getByText(VERDICT_QUESTION)).toHaveCount(0);

    // Someone who may change the incident is offered Investigate now.
    await expect(
      waiting.getByRole("button", { name: "Investigate now" }),
    ).toBeEnabled();
    await expect(waiting.getByTestId("investigate-now-who")).toHaveCount(0);
    await expect(waiting.getByTestId("investigate-now-error")).toHaveCount(0);
  });

  test("Investigate now starts it at once, once, for this incident, and the card turns to the queued run", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(page, INCIDENT_PATH);
    const investigation: Locator = investigationCard(page);

    await waiting.getByRole("button", { name: "Investigate now" }).click();

    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Queued",
      { timeout: 30000 },
    );
    await expect(waitingBody(page)).toHaveCount(0);

    const started: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/investigate-now",
    );
    expect(started).toHaveLength(1);
    expect(started[0]!.method).toBe("POST");
    expect(started[0]!.body).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID,
    });
  });

  test("a refusal says why in the server's words, and the button stays for another try", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(
      page,
      INCIDENT_PATH,
      "ai=waiting&fail=investigate-now",
    );

    await waiting.getByRole("button", { name: "Investigate now" }).click();

    const error: Locator = waiting.getByTestId("investigate-now-error");
    await expect(error).toHaveText(DAILY_LIMIT_REFUSAL);
    await expect(error).toHaveAttribute("role", "alert");
    await expect(
      waiting.getByRole("button", { name: "Investigate now" }),
    ).toBeEnabled();
    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Waiting");
  });

  // #7359: the refusal in the reader's language, read as the page reads.
  test("in Arabic, the refusal says why in Arabic, right to left (?lang=ar&dir=auto)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=waiting&fail=investigate-now&lang=ar&dir=auto",
    );
    const button: Locator = waitingBody(page).getByRole("button", {
      name: ARABIC_INVESTIGATE_NOW,
    });
    await expect(button).toBeEnabled({ timeout: 30000 });

    await button.click();

    const error: Locator = waitingBody(page).getByTestId(
      "investigate-now-error",
    );
    await expect(error).toHaveAttribute("role", "alert");
    await expect(error).toContainText(ARABIC_DAILY_LIMIT_START);
    await expect(error).not.toContainText("daily AI limit");
    expect(
      await firstWordsPlace(error, ARABIC_DAILY_LIMIT_START.split(" ")[0]!),
    ).toEqual({ direction: "rtl", startsAtTheRight: true });
    await expect(button).toBeEnabled();
    await screenshotElement(
      investigationStep(page),
      "investigate-now-refused-ar",
    );
  });

  test("?ai=waiting-viewer: someone who may not change the incident is told who can, and gets no button", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(
      page,
      INCIDENT_PATH,
      "ai=waiting-viewer",
    );

    await expect(waiting.getByTestId("investigate-now-who")).toHaveText(
      "Someone who can edit this incident can start the investigation now.",
    );
    await expect(
      waiting.getByRole("button", { name: "Investigate now" }),
    ).toHaveCount(0);
  });

  /*
   * A day's wait from an incident declared late in the day ends tomorrow:
   * the heading says so, rather than "at 15 Sep, 5:20 PM".
   */
  test("?wait=tomorrow: a wait that ends after midnight says tomorrow at its time", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(
      page,
      INCIDENT_PATH,
      "ai=waiting&wait=tomorrow",
    );

    await expect(waiting.getByRole("heading", { level: 3 })).toHaveText(
      /^OneUptime AI investigates tomorrow at (5:20 PM|17:20) if this incident is still open$/,
    );
    await expect(waiting).toContainText(
      "An AI rule makes OneUptime AI wait 1,440 minutes, so incidents resolved by then are not investigated.",
    );
  });

  /*
   * The rule-wait job takes a record within the minute its wait ends, and
   * the card shows the run once it reads it. Until then the card names no
   * time gone by: OneUptime AI investigates shortly. Still waiting, still
   * startable.
   */
  test("?wait=ended: once the time has come, the card says shortly, naming no time gone by", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(
      page,
      ALERT_PATH,
      "ai=waiting&wait=ended",
    );

    await expect(waiting.getByRole("heading", { level: 3 })).toHaveText(
      "OneUptime AI investigates shortly if this alert is still open",
    );
    await expect(
      waiting.getByRole("button", { name: "Investigate now" }),
    ).toBeEnabled();
  });

  test("an alert's wait names the alert, and Investigate now starts it on the alert's lane", async ({
    page,
  }: {
    page: Page;
  }) => {
    const waiting: Locator = await openWaiting(page, ALERT_PATH);

    await expect(waiting.getByRole("heading", { level: 3 })).toHaveText(
      WAITING_ALERT_TITLE,
    );
    await expect(waiting).toContainText(WAITING_ALERT_DESCRIPTION);

    await waiting.getByRole("button", { name: "Investigate now" }).click();

    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Queued", { timeout: 30000 });
    expect(
      (await apiRequestsTo(page, "/ai-investigation/investigate-now")).map(
        (request: RecordedApiRequest): Record<string, unknown> => {
          return request.body;
        },
      ),
    ).toEqual([{ subjectType: "alert", subjectId: ALERT_ID }]);
  });

  test("on a phone the waiting card fits the screen, its button and words inside it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const waiting: Locator = await openWaiting(page, INCIDENT_PATH);
    const button: Locator = waiting.getByRole("button", {
      name: "Investigate now",
    });

    await button.scrollIntoViewIfNeeded();
    const [body, buttonBox] = (await documentBoxes(page, [
      waiting,
      button,
    ])) as [Box, Box];

    expect(buttonBox.x).toBeGreaterThanOrEqual(body.x - 0.5);
    expect(buttonBox.x + buttonBox.width).toBeLessThanOrEqual(
      body.x + body.width + 0.5,
    );
    // The page never scrolls sideways.
    await expectNoSidewaysScroll(page);
  });
});

/*
 * ---------------------------------------------------------------------------
 * A page OneUptime AI holds (#5351)
 * ---------------------------------------------------------------------------
 */

/*
 * An on-call rule set to After OneUptime AI tries holds the record's page
 * while OneUptime AI works on it (?hold=1): the AI card says so before
 * anything else, with when paging starts unless OneUptime AI resolves the
 * record - 18:31 for incident #1042 and 18:36 for alert #311, 30 minutes from
 * when each was declared - and Page now, for anyone who wants a person on it
 * at once. Someone acknowledging a record ends its hold, so the held pages
 * are opened before anybody did (?state=created). The notice reads the
 * record's on-call runs that wait, marked Holding, and nothing more.
 */
const ON_CALL_RUNS: string = "OnCallDutyPolicyExecutionLog";
const HOLD_QUERY: string = "state=created&hold=1";
const AI_HOLD_TITLE: string = "OneUptime AI is on it";
const PAGE_NOW: string = "Page now";
// AiFirstResponderAPI's refusal for someone who may not page on-call policies.
const PAGE_NOW_REFUSAL: string =
  "You need permission to page on-call policies to page now.";
// Why Page now is locked for someone the permissions certainly refuse.
const PAGE_NOW_LOCKED_REASON: string =
  "You do not have permission to page on-call policies.";

interface HeldRecord {
  kind: "incident" | "alert";
  path: string;
  // The record the notice reads the held runs of, as the fixture records it.
  recordQuery: Record<string, unknown>;
  sentence: RegExp;
}

const INCIDENT_HOLD: HeldRecord = {
  kind: "incident",
  path: INCIDENT_PATH,
  recordQuery: {
    triggeredByIncidentId: { _type: "ObjectID", value: INCIDENT_ID },
  },
  sentence:
    /^On-call paging starts at (6:31 PM|18:31) unless OneUptime AI resolves this incident first\.$/,
};

const ALERT_HOLD: HeldRecord = {
  kind: "alert",
  path: ALERT_PATH,
  recordQuery: { triggeredByAlertId: { _type: "ObjectID", value: ALERT_ID } },
  sentence:
    /^On-call paging starts at (6:36 PM|18:36) unless OneUptime AI resolves this alert first\.$/,
};

function aiHoldNotice(page: Page): Locator {
  return investigationCard(page).getByTestId("ai-hold-notice");
}

// What the page asked of the on-call runs: the notice's reads, and only them.
async function onCallRunReads(
  page: Page,
): Promise<Array<RecordedModelRequest>> {
  return (await fixture(page)).listRequests.filter(
    (request: RecordedModelRequest): boolean => {
      return request.modelName === ON_CALL_RUNS;
    },
  );
}

// The notice's one read: the record's runs OneUptime AI holds, the first to page.
function heldRunsRead(
  recordQuery: Record<string, unknown>,
): RecordedModelRequest {
  return {
    modelName: ON_CALL_RUNS,
    query: { ...recordQuery, status: "Waiting", aiHoldOutcome: "Holding" },
    select: { _id: true, pagingStartsAt: true },
    sort: { pagingStartsAt: "ASC" },
    skip: 0,
    limit: 1,
  };
}

async function openHeld(
  page: Page,
  pagePath: string,
  query: string = HOLD_QUERY,
): Promise<Locator> {
  await openOnTab(page, pagePath, "telemetry-ai", query);
  await expect(aiHoldNotice(page)).toBeVisible({ timeout: 30000 });
  return aiHoldNotice(page);
}

// Two frames on: an answer that has already arrived has been drawn.
async function afterNextPaint(page: Page): Promise<void> {
  await page.evaluate((): Promise<void> => {
    return new Promise<void>((resolve: () => void): void => {
      requestAnimationFrame((): void => {
        requestAnimationFrame((): void => {
          resolve();
        });
      });
    });
  });
}

test.describe("a page OneUptime AI holds (#5351)", () => {
  for (const held of [INCIDENT_HOLD, ALERT_HOLD]) {
    test(`the ${held.kind}'s AI card says first that OneUptime AI is on it, when paging starts, and offers Page now, reading only this ${held.kind}'s held pages (?hold=1)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const notice: Locator = await openHeld(page, held.path);

      await expect(
        notice.getByText(AI_HOLD_TITLE, { exact: true }),
      ).toBeVisible();
      await expect(notice.getByText(held.sentence)).toBeVisible();
      await expect(
        notice.getByRole("button", { name: PAGE_NOW }),
      ).toBeEnabled();
      // Read out as it changes, without taking the reader's focus.
      await expect(notice).toHaveAttribute("aria-live", "polite");
      // Nothing went wrong: no refusal under the words.
      await expect(notice.getByRole("alert")).toHaveCount(0);

      // The first thing in the card's region, above the report it holds.
      expect(
        await page
          .locator("#ai-investigation")
          .evaluate((region: Element): string | null => {
            return (
              region.firstElementChild?.getAttribute("data-testid") || null
            );
          }),
      ).toBe("ai-hold-notice");
      await expect(
        stepPillWords(investigationCard(page), "investigation"),
      ).toHaveText("Completed", { timeout: 30000 });

      /*
       * Every read of the on-call runs was the notice's, for this record's
       * held pages only: it reads again while a page is held.
       */
      const reads: Array<RecordedModelRequest> = await onCallRunReads(page);
      expect(reads.length).toBeGreaterThanOrEqual(1);
      for (const read of reads) {
        expect(read).toEqual(heldRunsRead(held.recordQuery));
      }

      await screenshotElement(notice, `ai-card-hold-${held.kind}`);
    });
  }

  test("with nothing held the card says nothing of it, though it asked: an incident and an alert, and an incident while others' pages are held", async ({
    page,
  }: {
    page: Page;
  }) => {
    const cases: Array<[string, string, Record<string, unknown>]> = [
      [INCIDENT_PATH, "state=created", INCIDENT_HOLD.recordQuery],
      [ALERT_PATH, "state=created", ALERT_HOLD.recordQuery],
      // OneUptime AI holds #1042's and #311's pages; #1029's hold ended long ago.
      [
        incidentPath(1029),
        "hold=1",
        {
          triggeredByIncidentId: {
            _type: "ObjectID",
            value: uuid("20000000", 1029),
          },
        },
      ],
    ];

    for (const [pagePath, query, recordQuery] of cases) {
      await openOnTab(page, pagePath, "telemetry-ai", query);
      await expect
        .poll(
          async (): Promise<number> => {
            return (await onCallRunReads(page)).length;
          },
          { timeout: 30000 },
        )
        .toBeGreaterThan(0);
      await afterNextPaint(page);

      await expect(aiHoldNotice(page)).toHaveCount(0);
      for (const read of await onCallRunReads(page)) {
        expect(read).toEqual(heldRunsRead(recordQuery));
      }
      expect(
        (await fixture(page)).unhandled,
        "requests the fixture does not model",
      ).toEqual([]);
    }
  });

  test("a reader who may not read on-call runs is told nothing, and nothing is read (?role=alert-member)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      ALERT_PATH,
      "telemetry-ai",
      `${HOLD_QUERY}&role=alert-member`,
    );
    // The card has drawn what it reads on its own.
    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Completed", { timeout: 30000 });
    await afterNextPaint(page);

    expect(await onCallRunReads(page)).toEqual([]);
    await expect(aiHoldNotice(page)).toHaveCount(0);
  });

  test("Page now pages people at once, once, for this incident, and the notice goes", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openHeld(page, INCIDENT_PATH);
    const readsBefore: number = (await onCallRunReads(page)).length;

    await notice.getByRole("button", { name: PAGE_NOW }).click();

    /*
     * Gone at once: the notice reads the hold again as soon as paging has
     * started, not on its next read every 15 seconds while a page is held.
     */
    await expect(aiHoldNotice(page)).toHaveCount(0, { timeout: 5000 });
    const pagesNow: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-first-responder/page-now",
    );
    expect(pagesNow).toHaveLength(1);
    expect(pagesNow[0]!.method).toBe("POST");
    expect(pagesNow[0]!.body).toEqual({ incidentId: INCIDENT_ID });
    // It read the hold again once paging had started, and found none.
    expect((await onCallRunReads(page)).length).toBeGreaterThan(readsBefore);
  });

  test("a refusal says why in the server's words, and Page now stays for another try (?fail=page-now)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openHeld(
      page,
      INCIDENT_PATH,
      `${HOLD_QUERY}&fail=page-now`,
    );

    await notice.getByRole("button", { name: PAGE_NOW }).click();

    await expect(notice.getByRole("alert")).toHaveText(PAGE_NOW_REFUSAL);
    await expect(notice.getByText(INCIDENT_HOLD.sentence)).toBeVisible();
    await expect(notice.getByRole("button", { name: PAGE_NOW })).toBeEnabled();
  });

  test("on a 390px phone the notice fits the card, Page now and its words inside it, and nothing scrolls sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const notice: Locator = await openHeld(page, INCIDENT_PATH);
    // What happened sits above the card: measure only once it stops moving.
    await expectWhatHappenedSettled(page);
    const button: Locator = notice.getByRole("button", { name: PAGE_NOW });
    await button.scrollIntoViewIfNeeded();

    const [cardBox, noticeBox, buttonBox] = (await documentBoxes(page, [
      investigationCard(page),
      notice,
      button,
    ])) as [Box, Box, Box];

    expect(noticeBox.x).toBeGreaterThanOrEqual(cardBox.x - 0.5);
    expect(noticeBox.x + noticeBox.width).toBeLessThanOrEqual(
      cardBox.x + cardBox.width + 0.5,
    );
    expect(buttonBox.x).toBeGreaterThanOrEqual(noticeBox.x - 0.5);
    expect(buttonBox.x + buttonBox.width).toBeLessThanOrEqual(
      noticeBox.x + noticeBox.width + 0.5,
    );
    expect(buttonBox.y + buttonBox.height).toBeLessThanOrEqual(
      noticeBox.y + noticeBox.height + 0.5,
    );
    // The sentence wraps rather than being cut.
    expect(await isOverflowing(notice.getByText(INCIDENT_HOLD.sentence))).toBe(
      false,
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    await screenshotElement(notice, "ai-card-hold-mobile");
  });

  /*
   * The notice is the card's own words on the card - no wash and no frame
   * of its own (it was a tinted, bordered box, a card inside the card): in
   * the dark theme its words and mark are the theme's light ones, read
   * against the dark card itself.
   */
  test("in the dark theme the notice is the card's words on the dark card, readable, with no wash or frame of its own (?theme=dark)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openHeld(
      page,
      INCIDENT_PATH,
      `${HOLD_QUERY}&theme=dark`,
    );
    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Completed", { timeout: 30000 });

    const look: {
      washes: Array<string>;
      frames: number;
      surface: string;
      mark: string;
      title: string;
      sentence: string;
    } = await notice.evaluate(
      (
        element: Element,
      ): {
        washes: Array<string>;
        frames: number;
        surface: string;
        mark: string;
        title: string;
        sentence: string;
      } => {
        const zeroAlpha: RegExp = /rgba\([^)]*,\s*0\)$/;
        const isClear: (color: string) => boolean = (
          color: string,
        ): boolean => {
          return color === "transparent" || zeroAlpha.test(color);
        };
        const outsideButton: Array<Element> = [
          element,
          ...Array.from(element.querySelectorAll("*")),
        ].filter((part: Element): boolean => {
          return !part.closest("button");
        });
        const words: Array<Element> = Array.from(element.querySelectorAll("p"));
        let surface: string = "";
        let ancestor: Element | null = element.parentElement;

        // The card's own surface, the first ground under the notice.
        while (ancestor && !surface) {
          const background: string =
            window.getComputedStyle(ancestor).backgroundColor;

          if (!isClear(background)) {
            surface = background;
          }

          ancestor = ancestor.parentElement;
        }

        return {
          washes: outsideButton
            .map((part: Element): string => {
              return window.getComputedStyle(part).backgroundColor;
            })
            .filter((color: string): boolean => {
              return !isClear(color);
            }),
          frames: outsideButton.filter((part: Element): boolean => {
            return parseFloat(window.getComputedStyle(part).borderTopWidth) > 0;
          }).length,
          surface: surface,
          mark: window.getComputedStyle(element.querySelector("svg") as Element)
            .color,
          title: words[0] ? window.getComputedStyle(words[0]).color : "",
          sentence: words[1] ? window.getComputedStyle(words[1]).color : "",
        };
      },
    );

    // No wash and no frame: the card's own ground.
    expect(look.washes).toEqual([]);
    expect(look.frames).toBe(0);
    expect(look.surface).toBe("rgb(23, 32, 51)");
    // The light indigo mark, and words readable on the dark card.
    expect(look.mark).toBe("rgb(165, 180, 252)");
    expect(contrastRatio(look.title, look.surface)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(look.sentence, look.surface)).toBeGreaterThanOrEqual(
      4.5,
    );

    await screenshotElement(notice, "ai-card-hold-dark");
  });

  /*
   * Page now takes the permission to page an on-call policy by hand. A
   * Viewer may read the hold, so is told AI is on it - and pressing Page
   * now was only ever refused. It is locked for them now, saying why, as
   * every locked action does; a phone's tap says why too.
   */
  test("a Viewer is told AI is on it, with Page now locked, saying why - nothing is sent (?role=viewer)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openHeld(
      page,
      INCIDENT_PATH,
      `${HOLD_QUERY}&role=viewer`,
    );
    const pageNow: Locator = notice.getByRole("button", { name: PAGE_NOW });

    await expect(pageNow).toBeDisabled();
    await notice.getByTestId("ai-hold-page-now-disabled-wrapper").hover();
    await expect(page.getByRole("tooltip")).toContainText(
      PAGE_NOW_LOCKED_REASON,
    );
    await screenshotElement(notice, "ai-card-hold-viewer");

    expect(
      await apiRequestsTo(page, "/ai-first-responder/page-now"),
    ).toHaveLength(0);
    expect(
      (await fixture(page)).unhandled,
      "requests the fixture does not model",
    ).toEqual([]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * One flat card
 * ---------------------------------------------------------------------------
 */

interface PanelOffender {
  tag: string;
  className: string;
  reason: string;
}

/*
 * Everything inside the AI card that paints a panel of its own, read from the
 * browser's computed styles: a tinted background, a frame on all four sides,
 * or a shadow, on anything big enough to be a region (small marks such as a
 * spinner are not panels). Controls (buttons, links, tabs, the verdict's
 * answer group, the rows block of an evidence query, and the conversation's
 * text box together with the frame drawn around it), inline code and
 * collapsed content are left out. So are the two things in an answer that
 * keep a frame on purpose, each a named group: a chart or table (a figure,
 * framed wherever it is drawn) and an action waiting for approval - and each
 * step's status pill (block 43), a pill on its title's line as the card's
 * header pill was, never a panel around content. The card
 * used to hold a tinted summary box, a report box with an amber callout
 * inside it, a details box and an actions box, and its conversation gray
 * steps, a red error, bordered action rows and source pills.
 *
 * The card is read at rest. A row's hover wash is not a panel, but one caught
 * fading out reads as a tinted background: clicking an evidence row moves the
 * pointer off the Evidence and activity header it opened, whose wash then
 * fades for 150ms. So the pointer is parked off the card and transitions are
 * suspended while the styles are read, which settles every wash at once.
 */
async function panelsInsideTheCard(page: Page): Promise<Array<PanelOffender>> {
  await page.mouse.move(0, 0);

  return page
    .locator("#ai-investigation")
    .evaluate((region: Element): Array<PanelOffender> => {
      const offenders: Array<PanelOffender> = [];
      const atRest: HTMLStyleElement = document.createElement("style");
      atRest.textContent =
        "*, *::before, *::after { transition: none !important; }";
      document.head.appendChild(atRest);
      // Declared in here: this callback runs in the page, not in Node.
      const zeroAlphaRgba: RegExp = /rgba\([^)]*,\s*0\)$/;
      const isTransparent: (color: string) => boolean = (
        color: string,
      ): boolean => {
        return (
          color === "transparent" ||
          zeroAlphaRgba.test(color) ||
          color === "rgba(0, 0, 0, 0)"
        );
      };

      const isFramed: (element: Element) => boolean = (
        element: Element,
      ): boolean => {
        const style: CSSStyleDeclaration = window.getComputedStyle(element);

        return ["top", "right", "bottom", "left"].every(
          (side: string): boolean => {
            return (
              parseFloat(style.getPropertyValue(`border-${side}-width`)) > 0 &&
              style.getPropertyValue(`border-${side}-style`) !== "none"
            );
          },
        );
      };

      /*
       * A textarea draws no border of its own: the frame around it (the
       * nearest framed ancestor) is what shows it as a text box, so the two
       * are one control, like a button.
       */
      const textBoxFrames: Array<Element> = [];

      for (const textBox of Array.from(region.querySelectorAll("textarea"))) {
        let ancestor: Element | null = textBox.parentElement;

        while (ancestor && ancestor !== region) {
          if (isFramed(ancestor)) {
            textBoxFrames.push(ancestor);
            break;
          }

          ancestor = ancestor.parentElement;
        }
      }

      for (const element of Array.from(region.querySelectorAll("*"))) {
        if (
          element.closest(
            "button, a, [role='tab'], [role='group'], code, pre, kbd, [hidden], textarea, [data-testid='ai-card-step-investigation-status'], [data-testid='ai-card-step-remediation-status']",
          ) ||
          textBoxFrames.some((frame: Element): boolean => {
            return frame.contains(element);
          })
        ) {
          continue;
        }

        const rect: DOMRect = element.getBoundingClientRect();

        if (rect.width < 40 || rect.height < 24) {
          continue;
        }

        const style: CSSStyleDeclaration = window.getComputedStyle(element);
        const shadowColors: Array<string> =
          style.boxShadow === "none"
            ? []
            : style.boxShadow.match(/rgba?\([^)]*\)/g) || [];
        const hasShadow: boolean = shadowColors.some(
          (color: string): boolean => {
            return !isTransparent(color);
          },
        );
        const reasons: Array<string> = [];

        if (!isTransparent(style.backgroundColor)) {
          reasons.push(`background ${style.backgroundColor}`);
        }

        if (isFramed(element)) {
          reasons.push("framed");
        }

        if (hasShadow) {
          reasons.push(`shadow ${style.boxShadow}`);
        }

        if (reasons.length > 0) {
          offenders.push({
            tag: element.tagName.toLowerCase(),
            className: element.getAttribute("class") || "",
            reason: reasons.join(", "),
          });
        }
      }

      atRest.remove();

      return offenders;
    });
}

interface CardState {
  name: string;
  query: string;
  badge: string;
}

const CARD_STATES: ReadonlyArray<CardState> = [
  { name: "a completed report", query: "", badge: "Completed" },
  {
    name: "a report with cluster access notes",
    query: "clusters=mixed",
    badge: "Completed",
  },
  { name: "a legacy report", query: "ai=legacy", badge: "Completed" },
  {
    name: "a running investigation",
    query: "ai=running",
    badge: "Investigating…",
  },
  {
    name: "a running investigation with cluster access notes",
    query: "ai=running&clusters=mixed",
    badge: "Investigating…",
  },
  { name: "a queued investigation", query: "ai=queued", badge: "Queued" },
  {
    name: "a failed investigation",
    query: "ai=failed",
    badge: "Did not finish",
  },
  {
    name: "a report being prepared",
    query: "ai=pending",
    badge: "Preparing report…",
  },
  { name: "no investigation", query: "ai=none", badge: "Not investigated" },
  // An incident checked again after an alert opened (?linked=followup).
  {
    name: "a follow-up check's report",
    query: "linked=followup",
    badge: "Completed",
  },
  {
    name: "a follow-up check running",
    query: "ai=running&linked=followup",
    badge: "Investigating…",
  },
  // An investigation rule's wait (issue #5074, ?ai=waiting).
  {
    name: "an investigation waiting for its rule",
    query: "ai=waiting",
    badge: "Waiting",
  },
  // A page OneUptime AI holds (#5351): "OneUptime AI is on it", Page now.
  {
    name: "a page OneUptime AI holds",
    query: "state=created&hold=1",
    badge: "Completed",
  },
  /*
   * Between attempts (issue #6437): it tries again two minutes from now.
   * Last, as the states above are named by their place in this list.
   */
  {
    name: "an investigation waiting to try again",
    query: "ai=retrying",
    badge: "Trying again soon",
  },
];

async function openCardState(page: Page, state: CardState): Promise<Locator> {
  await openOnTab(page, INCIDENT_PATH, "telemetry-ai", state.query);
  const investigation: Locator = investigationCard(page);
  await expect(stepPillWords(investigation, "investigation")).toHaveText(
    state.badge,
    { timeout: 30000 },
  );
  // What happened sits above the card: measure only once it stops moving.
  await expectWhatHappenedSettled(page);
  return investigation;
}

test.describe("one flat AI investigation card", () => {
  for (const state of CARD_STATES) {
    test(`${state.name} is one card with no panel inside it`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const investigation: Locator = await openCardState(page, state);

      // No card inside the card.
      await expect(investigation.getByTestId("card")).toHaveCount(0);
      expect(await panelsInsideTheCard(page)).toEqual([]);
    });
  }

  test("an open section and an expanded evidence row still draw no panel", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);
    const details: Locator = await expandEvidence(page, "C5");
    await expect(details.locator("pre")).toBeVisible();

    expect(await panelsInsideTheCard(page)).toEqual([]);
  });

  test("every heading in the card shares one size, weight and colour", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "clusters=mixed");

    const headings: Array<{ text: string; style: string }> = await page
      .locator("#ai-investigation h3")
      .evaluateAll(
        (elements: Array<Element>): Array<{ text: string; style: string }> => {
          return elements
            .filter((element: Element): boolean => {
              return !element.closest("[hidden]");
            })
            .map((element: Element): { text: string; style: string } => {
              const style: CSSStyleDeclaration =
                window.getComputedStyle(element);
              return {
                text: element.textContent || "",
                style: [
                  style.fontSize,
                  style.fontWeight,
                  style.color,
                  style.textTransform,
                  style.letterSpacing,
                ].join(" "),
              };
            });
        },
      );

    expect(
      headings.map((heading: { text: string }): string => {
        return heading.text;
      }),
    ).toEqual([
      // The first step, its report opened: what OneUptime AI found.
      "Investigation",
      "Summary",
      "Most likely root cause",
      "Evidence",
      "Suggested next steps",
      "Evidence and activity",
      VERDICT_QUESTION,
      // The second step: what OneUptime AI is doing to fix it (block 43).
      "Remediation",
      // The shared conversation under both.
      "Ask OneUptime AI",
    ]);
    expect(
      new Set(
        headings.map((heading: { style: string }): string => {
          return heading.style;
        }),
      ).size,
    ).toBe(1);
    // A plain title: 14px semibold near-black, never an uppercase label.
    expect(headings[0]!.style).toBe("14px 600 rgb(17, 24, 39) none normal");
  });

  test("the status pill is the same neutral pill in every state", async ({
    page,
  }: {
    page: Page;
  }) => {
    const looks: Array<string> = [];

    for (const state of CARD_STATES) {
      const investigation: Locator = await openCardState(page, state);
      looks.push(
        await stepPill(investigation, "investigation").evaluate(
          (element: Element): string => {
            const style: CSSStyleDeclaration = window.getComputedStyle(element);
            return [
              style.backgroundColor,
              style.color,
              style.boxShadow,
              style.borderRadius,
            ].join(" | ");
          },
        ),
      );
    }

    expect(new Set(looks).size).toBe(1);
    // gray-50 behind gray-700 text: the colour is only in the small mark.
    expect(looks[0]).toContain("rgb(249, 250, 251) | rgb(55, 65, 81)");
  });

  test("the report opens the investigation step and the rating closes it, before Remediation", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "clusters=mixed");
    const investigation: Locator = investigationCard(page);

    await expectAbove(
      investigation.getByTestId("card-description"),
      summarySection(page),
      "the title before the summary",
    );
    await expectAbove(
      page.getByTestId("investigation-report-footer"),
      page.getByTestId("cluster-access-notice"),
      "the report before the cluster notes",
    );
    await expectAbove(
      page.getByTestId("cluster-access-notice"),
      investigationDetails(page),
      "the cluster notes before the working",
    );
    await expectAbove(
      investigationDetails(page),
      page.getByTestId("investigation-actions"),
      "the working before the rating",
    );
    /*
     * The rating is all that is left of the actions: the fix pull request
     * is the Remediation step's (block 43).
     */
    await expect(
      page
        .getByTestId("investigation-actions")
        .getByRole("heading", { level: 3 }),
    ).toHaveText([VERDICT_QUESTION]);
    await expectAbove(
      page.getByTestId("investigation-actions"),
      reportToggle(page),
      "the rating, then Show less",
    );
    await expectAbove(
      reportToggle(page),
      remediationStep(page),
      "the investigation, then the remediation",
    );
  });

  test("hairlines, not boxes, split the report from its working and its actions", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);

    for (const locator of [
      investigationDetails(page),
      page.getByTestId("investigation-actions"),
    ]) {
      const borders: Array<string> = await locator.evaluate(
        (element: Element): Array<string> => {
          const style: CSSStyleDeclaration = window.getComputedStyle(element);
          return [
            style.borderTopWidth,
            style.borderRightWidth,
            style.borderBottomWidth,
            style.borderLeftWidth,
          ];
        },
      );
      expect(borders).toEqual(["1px", "0px", "0px", "0px"]);
    }
  });

  test("cluster access notes are plain lines, and the fix link opens the cluster's AI agent page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "clusters=mixed");
    const notice: Locator = page.getByTestId("cluster-access-notice");

    await expect(page.getByTestId("cluster-access-run-usage")).toHaveText(
      "This investigation used OneUptime data only — no kubectl commands were run.",
    );
    const reachable: Locator = page.getByTestId("cluster-access-reachable");
    await expect(reachable).toHaveText(
      "OneUptime AI currently has read-only kubectl access to prod-eu-west-1 (fixes ask for your approval).",
    );
    await expect(
      reachable.getByRole("link", { name: "prod-eu-west-1" }),
    ).toHaveAttribute(
      "href",
      `${DASHBOARD}/kubernetes/83000000-0000-4000-8000-000000000001/ai/agent`,
    );

    const unreachable: Locator = page.getByTestId("cluster-access-unreachable");
    await expect(unreachable).toContainText(
      'OneUptime AI cannot currently reach cluster "staging-us-east-1" with kubectl',
    );
    await expect(unreachable).toContainText(
      "Why: The Kubernetes AI agent is not connected.",
    );
    await expect(unreachable).toContainText(
      "What to do: Install the Kubernetes AI agent",
    );

    // Each note is a line with a mark, not a tinted box.
    for (const row of await notice.locator(":scope > div").all()) {
      const look: { background: string; border: string } = await row.evaluate(
        (element: Element): { background: string; border: string } => {
          const style: CSSStyleDeclaration = window.getComputedStyle(element);
          return {
            background: style.backgroundColor,
            border: style.borderTopWidth,
          };
        },
      );
      expect(look).toEqual({ background: "rgba(0, 0, 0, 0)", border: "0px" });
      await expect(row.locator("svg").first()).toBeVisible();
    }

    await unreachable
      .getByRole("link", { name: "Open the cluster's AI agent page" })
      .click();
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "KUBERNETES_CLUSTER_VIEW_AI_AGENT",
    );
    expect(new URL(page.url()).pathname).toBe(
      `${DASHBOARD}/kubernetes/83000000-0000-4000-8000-000000000002/ai/agent`,
    );
  });

  test("a live run lists its cluster access before its steps", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=running&clusters=mixed",
    );
    const live: Locator = investigationCard(page).getByRole("region", {
      name: "Live investigation",
      exact: true,
    });

    await expect(
      live.getByRole("heading", {
        level: 3,
        name: "OneUptime AI is investigating",
      }),
    ).toBeVisible({ timeout: 30000 });
    await expect(live).toContainText(
      "Reading this project's telemetry and running read-only kubectl on the cluster, narrating every step. Nothing is changed.",
    );
    await expect(page.getByTestId("cluster-access-unreachable")).toContainText(
      'Investigating with OneUptime data only — no kubectl access to cluster "staging-us-east-1"',
    );
    // What the run did is only said once it has finished.
    await expect(page.getByTestId("cluster-access-run-usage")).toHaveCount(0);
    await expectAbove(
      page.getByTestId("cluster-access-notice"),
      live.getByText("Starting investigation", { exact: true }),
      "cluster access before the steps",
    );
  });

  test("a chip's highlight reaches past the text while the row and its divider stay put", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);
    const list: Locator = await openEvidence(page);
    const tabs: Locator = investigationDetails(page).getByRole("tablist");
    const row: Locator = evidenceRow(page, "C3");
    const restingBox: Box = await documentBox(row);

    await citationChip(summarySection(page), "C3").click();
    await expect(row).toHaveAttribute("data-highlighted", "true");

    // The wash fades in over 300ms, so read it once it has settled.
    await expect
      .poll(
        async (): Promise<{
          left: string;
          right: string;
          background: string;
        }> => {
          return row.evaluate(
            (
              element: Element,
            ): { left: string; right: string; background: string } => {
              const style: CSSStyleDeclaration = window.getComputedStyle(
                element,
                "::before",
              );
              return {
                left: style.left,
                right: style.right,
                background: style.backgroundColor,
              };
            },
          );
        },
      )
      .toEqual({
        left: "-12px",
        right: "-12px",
        // indigo-50 at 70%.
        background: "rgba(238, 242, 255, 0.7)",
      });

    // The row itself does not move, so its divider keeps to the text width.
    const highlightedBox: Box = await documentBox(row);
    expect(highlightedBox.x).toBeCloseTo(restingBox.x, 0);
    expect(highlightedBox.width).toBeCloseTo(restingBox.width, 0);
    const [listBox, tabsBox] = (await documentBoxes(page, [list, tabs])) as [
      Box,
      Box,
    ];
    expect(highlightedBox.width).toBeCloseTo(listBox.width, 0);
    expect(listBox.x).toBeCloseTo(tabsBox.x, 0);
    expect(listBox.width).toBeCloseTo(tabsBox.width, 0);

    // The highlight fades after two seconds.
    await expect(row).not.toHaveAttribute("data-highlighted", "true", {
      timeout: 5000,
    });
  });

  test("in the dark theme a chip's highlight uses the dark indigo wash", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "theme=dark");
    await openEvidence(page);
    const row: Locator = evidenceRow(page, "C3");

    await citationChip(summarySection(page), "C3").click();
    await expect(row).toHaveAttribute("data-highlighted", "true");
    // The wash fades in over 300ms, so read it once it has settled.
    await expect
      .poll(async (): Promise<string> => {
        return row.evaluate((element: Element): string => {
          return window.getComputedStyle(element, "::before").backgroundColor;
        });
      })
      .toBe("rgba(49, 46, 129, 0.35)");
  });
});

/*
 * ---------------------------------------------------------------------------
 * One AI card: the investigation and the conversation
 * ---------------------------------------------------------------------------
 * The investigation and "Ask OneUptime AI" used to read as two cards. With no
 * run they were two (the explanation of why nothing was investigated, and the
 * conversation in a card of its own under it); with a run the conversation
 * sat in the card behind an icon tile and a header of its own. The card now
 * closes with the conversation in every state, drawn like its other rows.
 */

const CONVERSATION_TITLE: string = "Ask OneUptime AI";
const WORKING_PLACEHOLDER: string =
  "Type your next question — send it when this answer finishes…";
const SENT_ANSWER: string =
  "checkout-api is still the only service above its latency threshold: its p95 is back under 500 ms since 18:12 and no other monitor has changed state";
const USUAL_SUGGESTIONS: ReadonlyArray<string> = [
  "What should I do right now?",
  "What changed just before this?",
  "Is anything else affected?",
  "Draft a status update",
  "Acknowledge this incident",
];
const ROOT_CAUSE_SUGGESTION: string = "What is the root cause?";
// A resolved incident's, in the places of what to do now and what else it affects.
const RESOLVED_SUGGESTIONS: ReadonlyArray<string> = [
  "Prevent a repeat",
  "What changed just before this?",
  "Response timeline",
  "Draft a status update",
];
// indigo-600: the page's primary buttons, and OneUptime AI's mark.
const INDIGO_600: string = "rgb(79, 70, 229)";

function conversation(page: Page): Locator {
  return page.getByTestId("investigation-conversation");
}

function composerBox(page: Page): Locator {
  return conversation(page).getByRole("textbox", { name: CONVERSATION_TITLE });
}

// The frame drawn around the text box, its mode picker and Send.
function composerFrame(page: Page): Locator {
  return conversation(page)
    .getByTestId("investigation-conversation-composer")
    .locator(":scope > div")
    .first();
}

/*
 * Send, and Stop in its place while the AI works: the shared Button's icon
 * buttons (#9195), each named by what it does - and Send by its key - as
 * its tooltip says it.
 */
function sendButton(page: Page): Locator {
  return conversation(page).getByRole("button", { name: "Send (Enter)" });
}

function stopButton(page: Page): Locator {
  return conversation(page).getByRole("button", { name: "Stop generating" });
}

function modePicker(page: Page): Locator {
  return conversation(page).getByTitle("Choose what the AI is allowed to do");
}

/*
 * The picker's menu, drawn on the tooltip layer (LayeredPopover) and placed
 * against the window, so no box the card sits in cuts it off (#9910): it is
 * not inside the card's conversation, whose edges it is measured against.
 */
function modeMenu(page: Page): Locator {
  return page.getByRole("menu", { name: "AI permissions" });
}

function modeCaption(page: Page): Locator {
  return conversation(page).getByTestId("investigation-conversation-mode");
}

function suggestions(page: Page): Locator {
  return conversation(page)
    .getByRole("group", { name: "Suggested questions" })
    .getByRole("button");
}

function questions(page: Page): Locator {
  return conversation(page).getByTestId("investigation-conversation-question");
}

function answers(page: Page): Locator {
  return conversation(page).getByTestId("investigation-conversation-answer");
}

function thread(page: Page): Locator {
  return conversation(page).getByRole("log");
}

function showEarlier(page: Page): Locator {
  return conversation(page).getByTestId(
    "investigation-conversation-show-earlier",
  );
}

function sources(answer: Locator): Locator {
  return answer
    .getByTestId("investigation-conversation-sources")
    .getByRole("listitem");
}

async function openConversation(
  page: Page,
  query: string,
  pagePath: string = INCIDENT_PATH,
): Promise<Locator> {
  await openOnTab(page, pagePath, "telemetry-ai", query);
  await expect(
    conversation(page).getByRole("heading", {
      level: 3,
      name: CONVERSATION_TITLE,
    }),
  ).toBeVisible({ timeout: 30000 });
  // The thread has loaded: either it shows messages or it suggests some.
  await expect(
    conversation(page).getByText("Loading the conversation…"),
  ).toHaveCount(0);
  return conversation(page);
}

interface TextLook {
  fontSize: string;
  fontWeight: string;
  color: string;
}

async function textLook(locator: Locator): Promise<TextLook> {
  return locator.evaluate((element: Element): TextLook => {
    const style: CSSStyleDeclaration = window.getComputedStyle(element);
    return {
      fontSize: style.fontSize,
      fontWeight: style.fontWeight,
      color: style.color,
    };
  });
}

interface FrameLook {
  background: string;
  borders: Array<string>;
  shadow: string;
}

async function frameLook(locator: Locator): Promise<FrameLook> {
  return locator.evaluate((element: Element): FrameLook => {
    const style: CSSStyleDeclaration = window.getComputedStyle(element);
    return {
      background: style.backgroundColor,
      borders: [
        style.borderTopWidth,
        style.borderRightWidth,
        style.borderBottomWidth,
        style.borderLeftWidth,
      ],
      shadow: style.boxShadow,
    };
  });
}

const NO_FRAME: FrameLook = {
  background: "rgba(0, 0, 0, 0)",
  borders: ["0px", "0px", "0px", "0px"],
  shadow: "none",
};

test.describe("one AI card: the investigation and the conversation", () => {
  for (const state of CARD_STATES) {
    test(`${state.name}: the conversation closes the one AI card`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const investigation: Locator = await openCardState(page, state);
      await expect(
        conversation(page).getByRole("heading", {
          level: 3,
          name: CONVERSATION_TITLE,
        }),
      ).toBeVisible();

      // One AI card on the page, and the conversation is inside it.
      await expect(investigation).toHaveCount(1);
      await expect(
        investigation.getByTestId("investigation-conversation"),
      ).toHaveCount(1);
      await expect(conversation(page)).toHaveCount(1);
      await expect(
        page.getByTestId("card").filter({ has: conversation(page) }),
      ).toHaveCount(1);

      // No card, and no card-level heading, of its own.
      await expect(card(page, CONVERSATION_TITLE)).toHaveCount(0);
      await expect(
        page.getByRole("heading", { level: 2, name: CONVERSATION_TITLE }),
      ).toHaveCount(0);
      await expect(conversation(page).getByTestId("card")).toHaveCount(0);

      // It is the last thing in the card's region.
      expect(
        await page
          .locator("#ai-investigation")
          .evaluate((region: Element): string | null => {
            return region.lastElementChild?.getAttribute("data-testid") || null;
          }),
      ).toBe("investigation-conversation");

      // And the card ends with its composer: nothing follows it but padding.
      const [cardBox, composer] = (await documentBoxes(page, [
        investigation.locator(":scope > div").first(),
        conversation(page).getByTestId("investigation-conversation-composer"),
      ])) as [Box, Box];
      const gap: number =
        cardBox.y + cardBox.height - (composer.y + composer.height);
      expect(gap).toBeGreaterThanOrEqual(20);
      expect(gap).toBeLessThanOrEqual(32);
    });
  }

  test("the alert page has the same one card", async ({
    page,
  }: {
    page: Page;
  }) => {
    // A new alert (?state=created): nobody has acknowledged it yet.
    for (const query of ["state=created", "state=created&ai=none"]) {
      await openConversation(page, query, ALERT_PATH);

      await expect(investigationCard(page)).toHaveCount(1);
      await expect(
        investigationCard(page).getByTestId("investigation-conversation"),
      ).toHaveCount(1);
      await expect(card(page, CONVERSATION_TITLE)).toHaveCount(0);
      await expect(
        suggestions(page).filter({ hasText: "Acknowledge this alert" }),
      ).toHaveCount(1);
    }
  });

  test("the conversation is drawn like the card's other rows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);
    const section: Locator = conversation(page);
    const heading: Locator = section.getByRole("heading", {
      level: 3,
      name: CONVERSATION_TITLE,
    });
    const verdictHeading: Locator = page
      .getByTestId("investigation-actions")
      .getByRole("heading", { level: 3, name: VERDICT_QUESTION });

    // A hairline above it and nothing else around it.
    expect(await frameLook(section)).toEqual({
      background: "rgba(0, 0, 0, 0)",
      borders: ["1px", "0px", "0px", "0px"],
      shadow: "none",
    });

    // The same title and the same quieter line under it as the verdict row.
    expect(await textLook(heading)).toEqual(await textLook(verdictHeading));
    const description: Locator = heading.locator("xpath=following-sibling::p");
    const verdictDescription: Locator = verdictHeading.locator(
      "xpath=following-sibling::p",
    );
    await expect(description).toHaveText(
      "Ask a follow-up question, or ask it to act. Everyone on this incident sees this conversation.",
    );
    expect(await textLook(description)).toEqual(
      await textLook(verdictDescription),
    );

    /*
     * The title starts at the card's left edge, where the steps' marks do:
     * the conversation follows both steps rather than sitting in one, and
     * there is no icon tile in front of it.
     */
    const [headingBox, sectionBox, markBox] = (await documentBoxes(page, [
      heading,
      section,
      page.getByTestId("ai-card-step-investigation-mark"),
    ])) as [Box, Box, Box];
    expect(headingBox.x).toBeCloseTo(sectionBox.x, 0);
    expect(headingBox.x).toBeCloseTo(markBox.x, 0);
    await expect(heading.locator("xpath=..").locator("svg")).toHaveCount(0);
  });

  test("each step's status pill sits on its title's line and ends at the edge the card's content ends at", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE);
    const investigation: Locator = investigationCard(page);
    const section: Box = await documentBox(conversation(page));

    // The default header: the card's title and description, no pill.
    await expect(investigation.getByTestId("card-header")).toHaveAttribute(
      "data-header-layout",
      "default",
    );
    await expect(
      investigation
        .getByTestId("card-header")
        .getByTestId("status-badge-label"),
    ).toHaveCount(0);

    for (const step of STEP_TITLES_AND_PILLS) {
      const [pill, title] = (await documentBoxes(page, [
        page.getByTestId(`${step.testId}-pill`),
        stepTitle(page, step),
      ])) as [Box, Box];
      // Beside the step's title, on its line.
      expect(pill.y, step.title).toBeLessThan(title.y + title.height);
      expect(pill.x, step.title).toBeGreaterThan(title.x + title.width);
      // At the card's content edge, where the hairlines end.
      expect(pill.x + pill.width, step.title).toBeCloseTo(
        section.x + section.width,
        0,
      );
    }
  });

  test.describe("what it suggests", () => {
    const CASES: ReadonlyArray<{
      name: string;
      query: string;
      description: string;
      labels: ReadonlyArray<string>;
    }> = [
      {
        name: "under a report it offers follow-ups",
        query: "state=created",
        description:
          "Ask a follow-up question, or ask it to act. Everyone on this incident sees this conversation.",
        labels: USUAL_SUGGESTIONS,
      },
      {
        name: "with nothing investigated it leads with the root-cause question",
        query: "ai=none&state=created",
        description:
          "Ask a question about this incident, or ask it to act. Everyone on this incident sees this conversation.",
        labels: [ROOT_CAUSE_SUGGESTION, ...USUAL_SUGGESTIONS],
      },
      {
        name: "after a run that stopped it leads with the root-cause question",
        query: "ai=failed&state=created",
        description:
          "Ask a question about this incident, or ask it to act. Everyone on this incident sees this conversation.",
        labels: [ROOT_CAUSE_SUGGESTION, ...USUAL_SUGGESTIONS],
      },
      {
        name: "while a run is investigating it does not",
        query: "ai=running&state=created",
        description:
          "Ask a question about this incident, or ask it to act. Everyone on this incident sees this conversation.",
        labels: USUAL_SUGGESTIONS,
      },
      {
        name: "while a run is queued it does not",
        query: "ai=queued&state=created",
        description:
          "Ask a question about this incident, or ask it to act. Everyone on this incident sees this conversation.",
        labels: USUAL_SUGGESTIONS,
      },
      {
        name: "while the report is being written it does not",
        query: "ai=pending&state=created",
        description:
          "Ask a question about this incident, or ask it to act. Everyone on this incident sees this conversation.",
        labels: USUAL_SUGGESTIONS,
      },
      /*
       * Where the incident stands: one acknowledged is not asked to be
       * acknowledged again, and a resolved one (the fixture's own) is asked
       * how the response went and what would stop it coming back.
       */
      {
        name: "an acknowledged incident is not asked to be acknowledged again",
        query: "state=ongoing",
        description:
          "Ask a follow-up question, or ask it to act. Everyone on this incident sees this conversation.",
        labels: USUAL_SUGGESTIONS.filter((label: string): boolean => {
          return label !== "Acknowledge this incident";
        }),
      },
      {
        name: "a resolved incident is asked how the response went and what would stop it coming back",
        query: "",
        description:
          "Ask a follow-up question, or ask it to act. Everyone on this incident sees this conversation.",
        labels: RESOLVED_SUGGESTIONS,
      },
      {
        name: "a resolved incident with nothing investigated still leads with the root-cause question",
        query: "ai=none",
        description:
          "Ask a question about this incident, or ask it to act. Everyone on this incident sees this conversation.",
        labels: [ROOT_CAUSE_SUGGESTION, ...RESOLVED_SUGGESTIONS],
      },
    ];

    for (const scenario of CASES) {
      test(scenario.name, async ({ page }: { page: Page }) => {
        const section: Locator = await openConversation(page, scenario.query);

        await expect(suggestions(page)).toHaveText([...scenario.labels]);
        await expect(
          section
            .getByRole("heading", { level: 3 })
            .locator("xpath=following-sibling::p"),
        ).toHaveText(scenario.description);
      });
    }

    test("the suggestions are plain chips straight above the composer", async ({
      page,
    }: {
      page: Page;
    }) => {
      // A new incident, so its one request to act is offered.
      const section: Locator = await openConversation(
        page,
        "ai=none&state=created",
      );
      const group: Locator = section.getByRole("group", {
        name: "Suggested questions",
      });

      // The sentence that only said the thread was empty is gone.
      await expect(section).not.toContainText("Nobody has asked anything yet");
      await expectAbove(group, composerFrame(page), "chips above the box");
      const [groupBox, frameBox] = (await documentBoxes(page, [
        group,
        composerFrame(page),
      ])) as [Box, Box];
      expect(frameBox.y - (groupBox.y + groupBox.height)).toBeLessThanOrEqual(
        20,
      );

      // Only the request to act carries a mark.
      const marked: Array<string> = await suggestions(page).evaluateAll(
        (chips: Array<Element>): Array<string> => {
          return chips
            .filter((chip: Element): boolean => {
              return chip.querySelector("svg") !== null;
            })
            .map((chip: Element): string => {
              return chip.textContent || "";
            });
        },
      );
      expect(marked).toEqual(["Acknowledge this incident"]);

      // White pills on a hairline: no shadow under them.
      for (const chip of await suggestions(page).all()) {
        const look: FrameLook = await frameLook(chip);
        expect(look.background).toBe("rgb(255, 255, 255)");
        expect(look.borders).toEqual(["1px", "1px", "1px", "1px"]);
        expect(look.shadow).toBe("none");
      }
    });
  });

  test.describe("asking", () => {
    test("a suggested question is asked on the click, answered live and cited", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(page, "ai=none");

      await suggestions(page)
        .filter({ hasText: ROOT_CAUSE_SUGGESTION })
        .click();

      // The question is in the thread at once, as the viewer's.
      await expect(questions(page)).toHaveCount(1);
      await expect(questions(page).first()).toContainText("You");
      await expect(questions(page).first()).toContainText(
        "What is the most likely root cause of this incident? Investigate it and cite the evidence.",
      );

      const sent: Array<RecordedApiRequest> = await apiRequestsTo(
        page,
        "/ai-investigation/conversation/send-message",
      );
      expect(sent).toHaveLength(1);
      expect(sent[0]!.body).toEqual({
        subjectType: "incident",
        subjectId: INCIDENT_ID,
        content:
          "What is the most likely root cause of this incident? Investigate it and cite the evidence.",
        // Nobody has chosen a mode: it asks before it changes anything.
        permissionMode: "AskForApproval",
        // The language the Dashboard is read in (#7247).
        language: "en",
        /*
         * The asker's zone, so a chart over days cuts them at the asker's
         * midnight (#7922, ffec1f96e59): the browser runs in UTC here (the
         * config's timezoneId), the listed zone the Dashboard names it by -
         * UTC itself since #8475, where moment guessed Africa/Abidjan.
         */
        timezone: "UTC",
      });

      // While it is written: a status line, Stop instead of Send.
      const answer: Locator = answers(page).first();
      await expect(answer.getByRole("status")).toHaveText(
        "OneUptime AI is working on your question…",
      );
      await expect(stopButton(page)).toBeVisible();
      await expect(sendButton(page)).toHaveCount(0);
      await expect(composerBox(page)).toHaveAttribute(
        "placeholder",
        WORKING_PLACEHOLDER,
      );
      // The suggestions leave once someone has asked.
      await expect(suggestions(page)).toHaveCount(0);

      // Then the answer, its citation and its source.
      await expect(answer).toContainText(SENT_ANSWER, { timeout: 20000 });
      await expect(answer).toHaveAttribute("data-status", "Completed");
      await expect(
        answer.getByRole("button", {
          name: "Citation C1: Monitors attached to checkout-api, right now",
        }),
      ).toBeVisible();
      await expect(sources(answer)).toHaveText([
        "C1Monitors attached to checkout-api, right now · 2 rows",
      ]);
      await expect(answer.getByRole("status")).toHaveCount(0);
      await expect(sendButton(page)).toBeVisible();
      await expect(stopButton(page)).toHaveCount(0);
      await expect(
        section.getByLabel("1 person has asked in this conversation"),
      ).toBeVisible();
      // Still one card.
      await expect(
        page.getByTestId("card").filter({ has: section }),
      ).toHaveCount(1);
    });

    test("a suggested action is put in the composer, never sent on the click", async ({
      page,
    }: {
      page: Page;
    }) => {
      // A new incident: nobody has acknowledged it yet.
      await openConversation(page, "state=created");

      await suggestions(page)
        .filter({ hasText: "Acknowledge this incident" })
        .click();

      await expect(composerBox(page)).toHaveValue("Acknowledge this incident.");
      await expect(sendButton(page)).toBeEnabled();
      await expect(questions(page)).toHaveCount(0);
      expect(
        await apiRequestsTo(
          page,
          "/ai-investigation/conversation/send-message",
        ),
      ).toEqual([]);
    });

    test("typing: Enter sends, Shift+Enter is a new line, and nothing is sent while an answer is written", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "");
      const box: Locator = composerBox(page);

      await expect(sendButton(page)).toBeDisabled();
      await box.click();
      await page.keyboard.type("Which deploy changed");
      await page.keyboard.press("Shift+Enter");
      await page.keyboard.type("DB_POOL_MAX?");

      await expect(box).toHaveValue("Which deploy changed\nDB_POOL_MAX?");
      expect(
        await apiRequestsTo(
          page,
          "/ai-investigation/conversation/send-message",
        ),
      ).toEqual([]);
      await expect(sendButton(page)).toBeEnabled();

      await page.keyboard.press("Enter");

      await expect(box).toHaveValue("");
      await expect(questions(page).first()).toContainText(
        "Which deploy changed",
      );
      // Focus stays in the box for the next question.
      await expect(box).toBeFocused();

      // Typing goes on; sending waits for the answer.
      await expect(stopButton(page)).toBeVisible();
      await page.keyboard.type("And who shipped it?");
      await page.keyboard.press("Enter");
      await expect(box).toHaveValue("And who shipped it?");
      expect(
        await apiRequestsTo(
          page,
          "/ai-investigation/conversation/send-message",
        ),
      ).toHaveLength(1);

      // Once it is answered the next one goes.
      await expect(answers(page).first()).toHaveAttribute(
        "data-status",
        "Completed",
        { timeout: 20000 },
      );
      await expect(sendButton(page)).toBeEnabled();
      await page.keyboard.press("Enter");
      await expect(questions(page)).toHaveCount(2);
      await expect(questions(page).nth(1)).toContainText("And who shipped it?");
      await expect(answers(page).nth(1)).toHaveAttribute(
        "data-status",
        "Completed",
        { timeout: 20000 },
      );
    });

    test("an answer being written can be stopped", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=working");
      const answer: Locator = answers(page).last();

      await expect(answer.getByRole("status")).toHaveText(
        "OneUptime AI is working on Sam Rivera's question…",
      );
      await stopButton(page).click();

      const cancelled: Array<RecordedApiRequest> = await apiRequestsTo(
        page,
        "/ai-investigation/conversation/cancel-run",
      );
      expect(cancelled).toHaveLength(1);
      expect(cancelled[0]!.body).toEqual({
        subjectType: "incident",
        subjectId: INCIDENT_ID,
      });
      await expect(answer).toHaveAttribute("data-status", "Cancelled");
      await expect(answer).toContainText(
        "Stopped before the answer was finished.",
      );
      await expect(answer.getByRole("status")).toHaveCount(0);
      await expect(
        answer.getByTestId("investigation-conversation-live-steps"),
      ).toHaveCount(0);
      await expect(sendButton(page)).toBeVisible();
    });

    test("?fail=conversation-send says why in a notice that can be put away", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(
        page,
        "fail=conversation-send",
      );

      await composerBox(page).fill("What changed?");
      await sendButton(page).click();

      const notice: Locator = section.getByTestId(
        "investigation-conversation-error",
      );
      await expect(notice).toHaveAttribute("role", "alert");
      await expect(notice).toContainText(
        "AI is turned off for this project. Turn it on in Project Settings → AI → AI Features, then ask again.",
      );
      // A line with a red mark: it was a red box.
      expect(await frameLook(notice)).toEqual(NO_FRAME);
      await expect(notice.locator("svg").first()).toBeVisible();
      await expectAbove(notice, composerFrame(page), "notice above the box");
      // What was typed is handed back, and nothing was added to the thread.
      await expect(composerBox(page)).toHaveValue("What changed?");
      await expect(questions(page)).toHaveCount(0);
      expect(await panelsInsideTheCard(page)).toEqual([]);

      await notice.getByRole("button", { name: "Dismiss" }).click();

      await expect(notice).toHaveCount(0);
      await expect(composerBox(page)).toHaveValue("What changed?");
    });

    test("?fail=conversation says the thread could not be loaded, and can retry", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(
        page,
        "fail=conversation",
      );

      await expect(section).toContainText(
        "Could not load the conversation: The conversation service is unavailable.",
      );
      await expect(suggestions(page)).toHaveCount(0);
      // The composer stays: the card still ends with it.
      await expect(composerBox(page)).toBeEnabled();

      const before: number = (
        await apiRequestsTo(page, "/ai-investigation/conversation")
      ).length;
      await section.getByRole("button", { name: "Try again" }).click();
      await expect
        .poll(async (): Promise<number> => {
          return (await apiRequestsTo(page, "/ai-investigation/conversation"))
            .length;
        })
        .toBeGreaterThan(before);
    });
  });

  test.describe("a shared thread", () => {
    test("?thread=answered shows who asked what and whom each answer was for", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(page, "thread=answered");

      await expect(questions(page)).toHaveCount(2);
      await expect(answers(page)).toHaveCount(2);
      await expect(questions(page).nth(0)).toContainText("Sam Rivera");
      await expect(questions(page).nth(0)).toContainText(
        "Is anything else affected by this incident?",
      );
      await expect(questions(page).nth(1)).toContainText("You");
      await expect(questions(page).nth(1)).toContainText(
        "Acknowledge this incident and tell me who is on call for checkout.",
      );
      // An answer to someone else says whose it is; the viewer's own does not.
      await expect(answers(page).nth(0)).toContainText("to Sam Rivera");
      await expect(answers(page).nth(1)).not.toContainText("to Maya Chen");
      // When each was said, against the page's pinned clock.
      await expect(questions(page).nth(0).locator("time")).toHaveText(
        "9 minutes ago",
      );
      await expect(answers(page).nth(0).locator("time")).toHaveText(
        "8 minutes ago",
      );

      await expect(
        section.getByLabel("2 people have asked in this conversation"),
      ).toHaveAttribute("title", "Sam Rivera, You");
      // An answered thread has no suggestions.
      await expect(suggestions(page)).toHaveCount(0);
    });

    test("an answer lists its sources, and one with a page of its own opens it", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=answered");
      const answer: Locator = answers(page).first();

      await expect(
        answer.getByRole("heading", { level: 4, name: "Sources" }),
      ).toBeVisible();
      await expect(sources(answer)).toHaveText([
        "C1db.client.connections.usage for orders-db, 17:30 – 18:15 UTC · 45 rows",
        'C2Logs matching "timeout acquiring connection" in cart-api · no rows',
        "C3Monitors attached to checkout-api, cart-api and orders-db · 4 rows",
      ]);

      // A quiet list: no pill around a source.
      for (const row of await sources(answer).all()) {
        expect(await frameLook(row)).toEqual(NO_FRAME);
        expect(await frameLook(row.locator(":scope > *").first())).toEqual(
          NO_FRAME,
        );
      }

      // Two have a page (metrics, logs); the third is a plain line.
      await expect(sources(answer).nth(0).getByRole("button")).toHaveCount(1);
      await expect(sources(answer).nth(1).getByRole("button")).toHaveAttribute(
        "title",
        'Logs matching "timeout acquiring connection" in cart-api — checked, found nothing',
      );
      await expect(sources(answer).nth(2).getByRole("button")).toHaveCount(0);

      await sources(answer).nth(0).getByRole("button").click();
      await expect(page.getByTestId("stub-page")).toHaveAttribute(
        "data-page",
        "METRICS",
      );

      // Back on the incident the thread is still there.
      await page.goBack();
      await expect(answers(page)).toHaveCount(2, { timeout: 30000 });
    });

    test("a citation in the answer's text opens the same evidence", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=answered");
      const answer: Locator = answers(page).first();
      const chip: Locator = answer.getByRole("button", {
        name: 'Citation C2: Logs matching "timeout acquiring connection" in cart-api',
      });

      await expect(chip).toHaveText("C2");
      // Evidence with no page of its own is a chip, never a dead button.
      await expect(
        answer.getByLabel(
          "Citation C3: Monitors attached to checkout-api, cart-api and orders-db",
        ),
      ).toHaveJSProperty("tagName", "SPAN");

      await chip.click();
      await expect(page.getByTestId("stub-page")).toHaveAttribute(
        "data-page",
        "LOGS",
      );
    });

    test("charts and tables are shown to the person who asked, as a figure of the answer", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=answered");

      // Sam's answer comes without its rows; the viewer's own has them.
      await expect(
        answers(page)
          .nth(0)
          .getByRole("group", { name: "Data from this answer" }),
      ).toHaveCount(0);
      const figure: Locator = answers(page)
        .nth(1)
        .getByRole("group", { name: "Data from this answer" });
      await expect(figure).toContainText("Checkout on-call — current shift");
      await expect(figure).toContainText("Jordan Patel");
      await expect(figure).toContainText("Alex Kim");
    });

    test("an action that ran is a line of the answer, and the answer can be copied", async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.addInitScript((): void => {
        Object.defineProperty(navigator, "clipboard", {
          configurable: true,
          value: {
            writeText: async (text: string): Promise<void> => {
              (window as unknown as { __copiedText?: string }).__copiedText =
                text;
            },
          },
        });
      });
      await openConversation(page, "thread=answered");
      const answer: Locator = answers(page).nth(1);
      const actions: Locator = answer.getByRole("list", { name: "Actions" });

      await expect(actions.getByRole("listitem")).toHaveText([
        "Acknowledge incident #1042 · Done",
      ]);
      await expect(actions.getByRole("listitem")).toHaveAttribute(
        "data-status",
        "Executed",
      );
      // A line with a mark: no bordered row, no chip, nothing to press.
      expect(await frameLook(actions.getByRole("listitem"))).toEqual(NO_FRAME);
      await expect(actions.getByRole("button")).toHaveCount(0);
      await expect(
        answer.getByRole("group", { name: "Actions waiting for approval" }),
      ).toHaveCount(0);

      const copyAnswer: Locator = answer.getByTestId(
        "investigation-conversation-copy-answer",
      );
      await expect(copyAnswer).toHaveText("Copy");
      await copyAnswer.click();
      await expect(copyAnswer).toHaveText("Copied");
      expect(
        await page.evaluate((): string => {
          return (
            (window as unknown as { __copiedText?: string }).__copiedText || ""
          );
        }),
      ).toBe(
        "Done — incident #1042 is acknowledged. **Jordan Patel** is on call for Checkout on-call until 20:00 UTC [C1].",
      );
    });

    test("?thread=working narrates the answer being written on a rule, with no box", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=working");
      const answer: Locator = answers(page).last();
      const steps: Locator = answer.getByTestId(
        "investigation-conversation-live-steps",
      );

      await expect(answer).toContainText("to Sam Rivera");
      await expect(steps).toContainText("Checking recent changes");
      await expect(steps).toContainText("Searching logs");
      expect(await frameLook(steps)).toEqual({
        background: "rgba(0, 0, 0, 0)",
        borders: ["0px", "0px", "0px", "2px"],
        shadow: "none",
      });
      await expectAbove(
        answer.getByRole("status"),
        steps,
        "what it is doing, then the steps",
      );
      await expect(composerBox(page)).toHaveAttribute(
        "placeholder",
        WORKING_PLACEHOLDER,
      );
      // The earlier, finished answer narrates nothing.
      await expect(
        answers(page)
          .first()
          .getByTestId("investigation-conversation-live-steps"),
      ).toHaveCount(0);
    });

    test("?thread=error says what went wrong in lines, not boxes", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=error");
      const failed: Locator = answers(page).nth(0);
      const stopped: Locator = answers(page).nth(1);
      const failure: Locator = failed.getByTestId(
        "investigation-conversation-answer-error",
      );

      await expect(failed).toHaveAttribute("data-status", "Error");
      await expect(failure).toHaveText(
        "The LLM provider returned 529 Overloaded three times. Nothing was changed.Ask again to retry.",
      );
      expect(await frameLook(failure)).toEqual(NO_FRAME);
      // The mark carries the colour (red-600).
      expect(
        await failure.locator("svg").evaluate((icon: Element): string => {
          return window.getComputedStyle(icon).color;
        }),
      ).toBe("rgb(220, 38, 38)");

      await expect(stopped).toHaveAttribute("data-status", "Cancelled");
      await expect(stopped).toContainText(
        "Stopped before the answer was finished.",
      );
      // The stop mark is a circle with a square in it, not an empty ring.
      expect(
        await stopped
          .locator("svg path")
          .last()
          .evaluate((mark: Element): number => {
            return (mark.getAttribute("d") || "").split("Z").length - 1;
          }),
      ).toBe(2);
      // Neither answer can be copied or has sources.
      await expect(
        conversation(page).getByRole("button", { name: "Copy" }),
      ).toHaveCount(0);
      // A thread whose last answer failed can be asked again.
      await expect(sendButton(page)).toBeVisible();
    });
  });

  test.describe("an action waiting for approval", () => {
    test("?thread=approval asks for a decision, and running it settles into a line", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=approval");
      const answer: Locator = answers(page).first();
      const prompt: Locator = answer.getByRole("group", {
        name: "Actions waiting for approval",
      });

      await expect(answer).toContainText(
        "I'd like to take this action. Review it and approve to continue.",
      );
      await expect(prompt).toContainText("The AI wants to perform 1 action");
      await expect(prompt).toContainText("Acknowledge incident #1042");
      // Nothing settled yet, and an answer is in flight.
      await expect(answer.getByRole("list", { name: "Actions" })).toHaveCount(
        0,
      );
      await expect(stopButton(page)).toBeVisible();

      await prompt.getByRole("button", { name: /Run 1 action/ }).click();

      const decisions: Array<RecordedApiRequest> = await apiRequestsTo(
        page,
        "/ai-investigation/conversation/respond-to-approval",
      );
      expect(decisions).toHaveLength(1);
      expect(decisions[0]!.body["subjectType"]).toBe("incident");
      expect(decisions[0]!.body["subjectId"]).toBe(INCIDENT_ID);
      expect(decisions[0]!.body["decisions"]).toEqual([
        { toolCallId: "call_acknowledge", approved: true },
      ]);

      await expect(answer).toContainText(
        "Done — incident #1042 is acknowledged.",
      );
      await expect(prompt).toHaveCount(0);
      await expect(
        answer.getByRole("list", { name: "Actions" }).getByRole("listitem"),
      ).toHaveText(["Acknowledge incident #1042 · Done"]);
      await expect(sendButton(page)).toBeVisible();
    });

    test("denying it leaves the incident alone and says so", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=approval");
      const answer: Locator = answers(page).first();

      await answer.getByRole("button", { name: "Deny all" }).click();

      const decisions: Array<RecordedApiRequest> = await apiRequestsTo(
        page,
        "/ai-investigation/conversation/respond-to-approval",
      );
      expect(decisions[0]!.body["decisions"]).toEqual([
        { toolCallId: "call_acknowledge", approved: false },
      ]);
      await expect(answer).toContainText(
        "Okay — I left incident #1042 as it is.",
      );
      const line: Locator = answer
        .getByRole("list", { name: "Actions" })
        .getByRole("listitem");
      await expect(line).toHaveText(["Acknowledge incident #1042 · Denied"]);
      await expect(line).toHaveAttribute("data-status", "Denied");
    });
  });

  test.describe("a long thread", () => {
    test("?thread=crowded opens on its newest messages, with the rest one click away", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(page, "thread=crowded");

      // Twelve messages: the last three exchanges show.
      await expect(showEarlier(page)).toHaveText("Show 6 earlier messages");
      await expect(questions(page)).toHaveCount(3);
      await expect(answers(page)).toHaveCount(3);
      await expect(questions(page).first()).toContainText("Alex Kim");
      await expectAbove(showEarlier(page), thread(page), "the fold on top");

      // Everyone who asked is counted, folded messages included.
      const participants: Locator = section.getByLabel(
        "6 people have asked in this conversation",
      );
      await expect(participants).toHaveAttribute(
        "title",
        "Sam Rivera, You, Jordan Patel, Alex Kim, Priya Nair, Diego Santos",
      );
      await expect(participants).toContainText("+2");

      await showEarlier(page).focus();
      await page.keyboard.press("Enter");

      await expect(questions(page)).toHaveCount(6);
      await expect(answers(page)).toHaveCount(6);
      await expect(questions(page).first()).toContainText("Sam Rivera");
      await expect(showEarlier(page)).toHaveCount(0);
      // The pressed button is gone, so the thread it revealed takes focus.
      await expect(thread(page)).toBeFocused();
    });

    test("no avatar hides the next one's initials", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(page, "thread=crowded");
      const marks: Array<Box> = await documentBoxes(
        page,
        await section
          .getByLabel("6 people have asked in this conversation")
          .locator(":scope > div > div")
          .all(),
      );

      expect(marks).toHaveLength(4);
      for (let index: number = 1; index < marks.length; index++) {
        const overlap: number =
          marks[index - 1]!.x + marks[index - 1]!.width - marks[index]!.x;
        // They used to overlap by 8px of a 24px disc, over the second letter.
        expect(overlap).toBeGreaterThan(0);
        expect(overlap).toBeLessThanOrEqual(4);
      }
    });

    test("the thread is part of the page, not a scrolling box inside the card", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "thread=crowded");
      await showEarlier(page).click();
      await expect(answers(page)).toHaveCount(6);

      // Nothing between the thread and the card clips or scrolls it.
      const clippers: Array<string> = await thread(page).evaluate(
        (log: Element): Array<string> => {
          const found: Array<string> = [];
          let element: Element | null = log;

          while (element && element.getAttribute("data-testid") !== "card") {
            const style: CSSStyleDeclaration = window.getComputedStyle(element);

            if (
              style.overflowY !== "visible" ||
              style.maxHeight !== "none" ||
              element.scrollHeight > element.clientHeight + 1
            ) {
              found.push(
                `${element.tagName.toLowerCase()}.${element.getAttribute("class")}`,
              );
            }

            element = element.parentElement;
          }

          return found;
        },
      );
      expect(clippers).toEqual([]);

      // It is as tall as its twelve messages: taller than the 640px box it had.
      expect((await documentBox(thread(page))).height).toBeGreaterThan(640);
      // And every message can be reached by scrolling the page alone.
      await questions(page).first().scrollIntoViewIfNeeded();
      await expect(questions(page).first()).toBeInViewport();
    });
  });

  test.describe("the composer", () => {
    test("is one framed control: the text, the mode with what it means, and Send", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "");
      const frame: Locator = composerFrame(page);

      // The dashboard's input frame: white, a gray-300 hairline all round.
      const look: {
        background: string;
        border: string;
        widths: Array<string>;
      } = await frame.evaluate(
        (
          element: Element,
        ): { background: string; border: string; widths: Array<string> } => {
          const style: CSSStyleDeclaration = window.getComputedStyle(element);
          return {
            background: style.backgroundColor,
            border: style.borderTopColor,
            widths: [
              style.borderTopWidth,
              style.borderRightWidth,
              style.borderBottomWidth,
              style.borderLeftWidth,
            ],
          };
        },
      );
      expect(look).toEqual({
        background: "rgb(255, 255, 255)",
        border: "rgb(209, 213, 219)",
        widths: ["1px", "1px", "1px", "1px"],
      });

      // Everything it needs is inside that frame (one layout: documentBoxes).
      const [frameBox, ...partBoxes]: Array<Box> = await documentBoxes(page, [
        frame,
        composerBox(page),
        modePicker(page),
        modeCaption(page),
        sendButton(page),
      ]);
      for (const box of partBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(frameBox!.x);
        expect(box.x + box.width).toBeLessThanOrEqual(
          frameBox!.x + frameBox!.width,
        );
        expect(box.y).toBeGreaterThanOrEqual(frameBox!.y);
        expect(box.y + box.height).toBeLessThanOrEqual(
          frameBox!.y + frameBox!.height,
        );
      }

      await expect(composerBox(page)).toHaveAttribute(
        "placeholder",
        "Ask about this incident, or ask OneUptime AI to act…",
      );
      await expect(modePicker(page)).toHaveText("Ask to act");
      await expect(modeCaption(page)).toHaveText(
        "Asks for approval before it changes anything.",
      );

      // One row under the text: the picker, its caption, then Send at the end.
      const [picker, caption, send]: Array<Box> = await documentBoxes(page, [
        modePicker(page),
        modeCaption(page),
        sendButton(page),
      ]);
      expect(caption!.x).toBeGreaterThan(picker!.x + picker!.width);
      expect(send!.x).toBeGreaterThan(caption!.x + caption!.width - 1);
      expect(
        Math.abs(picker!.y + picker!.height / 2 - (send!.y + send!.height / 2)),
      ).toBeLessThanOrEqual(3);
      // The caption fits on one line of the row.
      expect(caption!.height).toBeLessThanOrEqual(22);
    });

    /*
     * The box sizes itself to its text as it mounts, and on a page whose
     * styles are still being written (the Tailwind runtime) that read came
     * before the box's padding: 24px, the bare line, so its first line - the
     * placeholder - sat half under the row below until something was typed.
     * A floor of one padded line keeps it whole from the start.
     */
    test("shows its whole first line as the page opens, before anything is typed", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "");

      const box: Locator = composerBox(page);
      await expect(box).toHaveValue("");

      // Nothing of its first line is scrolled out of the box.
      await expect
        .poll(async (): Promise<number> => {
          return box.evaluate((element: Element): number => {
            const area: HTMLTextAreaElement = element as HTMLTextAreaElement;
            return area.scrollHeight - area.clientHeight;
          });
        })
        .toBeLessThanOrEqual(0);

      // One line of 24px with its 12px and 4px padding.
      const height: number = await box.evaluate((element: Element): number => {
        return element.getBoundingClientRect().height;
      });
      expect(height).toBeGreaterThanOrEqual(40);

      // And it still grows with the text, then shrinks back when cleared.
      await box.fill("One\nTwo\nThree");
      await expect
        .poll(async (): Promise<number> => {
          return box.evaluate((element: Element): number => {
            return element.getBoundingClientRect().height;
          });
        })
        .toBeGreaterThan(height);
      await box.fill("");
      await expect
        .poll(async (): Promise<number> => {
          return box.evaluate((element: Element): number => {
            return element.getBoundingClientRect().height;
          });
        })
        .toBe(height);
    });

    test("does not take focus when the page loads, and shows an indigo focus when used", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "");

      expect(
        await page.evaluate((): string => {
          return document.activeElement?.tagName || "";
        }),
      ).toBe("BODY");
      expect(
        await page.evaluate((): number => {
          return window.scrollY;
        }),
      ).toBe(0);

      await composerBox(page).click();

      await expect
        .poll(async (): Promise<string> => {
          return composerFrame(page).evaluate((element: Element): string => {
            return window.getComputedStyle(element).borderTopColor;
          });
        })
        .toBe("rgb(99, 102, 241)");
      // And a 1px ring of the same indigo round it, once it has faded in.
      await expect
        .poll(async (): Promise<string> => {
          return composerFrame(page).evaluate((element: Element): string => {
            return window.getComputedStyle(element).boxShadow;
          });
        })
        .toContain("rgb(99, 102, 241) 0px 0px 0px 1px");
    });

    test("Send is the page's primary colour, faded until there is something to send", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "");
      const look: () => Promise<string> = async (): Promise<string> => {
        return sendButton(page).evaluate((button: Element): string => {
          const style: CSSStyleDeclaration = window.getComputedStyle(button);
          return `${style.backgroundColor} ${style.opacity}`;
        });
      };

      // Locked as every locked button looks (#5482): its own indigo, at half strength.
      await expect(sendButton(page)).toBeDisabled();
      await expect.poll(look).toBe(`${INDIGO_600} 0.5`);

      await composerBox(page).fill("What changed?");

      await expect(sendButton(page)).toBeEnabled();
      await expect.poll(look).toBe(`${INDIGO_600} 1`);
    });

    for (const width of [1440, 390]) {
      test(`the mode's menu opens inside the card at ${width}px`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 900 });
        await openConversation(page, "ai=none");
        const cardBox: Box = await documentBox(
          investigationCard(page).locator(":scope > div").first(),
        );

        await modePicker(page).click();
        const menu: Locator = modeMenu(page);
        await expect(menu).toBeVisible();
        await expect(modePicker(page)).toHaveAttribute("aria-expanded", "true");

        // It used to open some 150px past the card's left edge.
        const [menuBox, picker] = (await documentBoxes(page, [
          menu,
          modePicker(page),
        ])) as [Box, Box];
        expect(menuBox.x).toBeGreaterThanOrEqual(cardBox.x);
        expect(menuBox.x).toBeCloseTo(picker.x, 0);
        expect(menuBox.x + menuBox.width).toBeLessThanOrEqual(width);
        // Above the picker, not over it.
        expect(menuBox.y + menuBox.height).toBeLessThanOrEqual(picker.y);

        await expect(menu.getByRole("menuitemradio")).toHaveCount(3);
        await expect(
          menu.getByRole("menuitemradio", { checked: true }),
        ).toContainText("Ask to act");

        await page.keyboard.press("Escape");
        await expect(menu).toHaveCount(0);
        await expect(modePicker(page)).toBeFocused();
        await expectNoSidewaysScroll(page, { tolerance: 1 });
      });
    }

    test("a chosen mode changes the caption and what the next question is sent with", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "");

      await modePicker(page).click();
      await modeMenu(page)
        .getByRole("menuitemradio", { name: /^Read-only/ })
        .click();

      await expect(modePicker(page)).toHaveText("Read-only");
      await expect(modeCaption(page)).toHaveText(
        "Only reads and answers. It never changes anything.",
      );
      await expect(modeMenu(page)).toHaveCount(0);

      await composerBox(page).fill("What changed?");
      await sendButton(page).click();

      await expect
        .poll(async (): Promise<Array<unknown>> => {
          return (
            await apiRequestsTo(
              page,
              "/ai-investigation/conversation/send-message",
            )
          ).map((request: RecordedApiRequest): unknown => {
            return request.body["permissionMode"];
          });
        })
        .toEqual(["ReadOnly"]);
      await expect(answers(page).first()).toHaveAttribute(
        "data-status",
        "Completed",
        { timeout: 20000 },
      );
    });

    test("with production's font the caption keeps to the picker's row in the two-thirds column of a 1280px page", async ({
      page,
    }: {
      page: Page;
    }) => {
      /*
       * Whether the caption fits beside the picker depends on the glyphs'
       * width: measured once the Inter the dashboard ships, which the
       * fixture serves as views/index.ejs declares it, has loaded.
       */
      await page.setViewportSize({ width: 1280, height: 900 });
      await openConversation(page, "");
      await waitForProductionFont(page);

      const [picker, caption, send] = (await documentBoxes(page, [
        modePicker(page),
        modeCaption(page),
        sendButton(page),
      ])) as [Box, Box, Box];

      for (const mode of ["Ask to act", "Read-only", "Auto-run"]) {
        await modePicker(page).click();
        await modeMenu(page)
          .getByRole("menuitemradio", { name: new RegExp(`^${mode}`) })
          .click();

        const fitted: Box = await documentBox(modeCaption(page));
        // One line of 12px text, between the picker and Send.
        expect(fitted.height, `${mode} caption height`).toBeLessThanOrEqual(22);
        expect(fitted.x).toBeGreaterThan(picker.x);
        expect(fitted.x + fitted.width).toBeLessThanOrEqual(send.x);
      }

      expect(caption.x).toBeGreaterThan(picker.x + picker.width);
    });
  });

  test.describe("no panel inside the card, whatever the thread holds", () => {
    const THREAD_STATES: ReadonlyArray<{ name: string; query: string }> = [
      { name: "an answered thread under a report", query: "thread=answered" },
      {
        name: "an answered thread with nothing investigated",
        query: "ai=none&thread=answered",
      },
      { name: "an answer being written", query: "thread=working" },
      { name: "a failed and a stopped answer", query: "thread=error" },
      { name: "a long thread", query: "ai=running&thread=crowded" },
      { name: "an action waiting for approval", query: "thread=approval" },
    ];

    for (const state of THREAD_STATES) {
      test(`${state.name} draws no panel`, async ({ page }: { page: Page }) => {
        await openConversation(page, state.query);

        /*
         * Two things keep a frame on purpose, each a named group: a chart or
         * table (a figure, framed wherever it is drawn) and an action waiting
         * for someone to approve it (the one place the card raises its voice).
         */
        expect(await panelsInsideTheCard(page)).toEqual([]);
        await expect(investigationCard(page).getByTestId("card")).toHaveCount(
          0,
        );
      });
    }

    test("the fix pull request and verdict messages are lines of their rows", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openAiReady(
        page,
        INCIDENT_PAGE,
        "codefix=act&fail=verdict,create-fix-task",
      );
      const investigation: Locator = investigationCard(page);

      await remediationStep(page)
        .getByRole("button", { name: OPEN_FIX_PR })
        .click();
      await investigation.getByRole("button", { name: "Confirmed" }).click();

      const fixError: Locator = remediationStep(page).getByTestId(
        "remediation-code-fix-error",
      );
      const verdictError: Locator = investigation.getByTestId(
        "investigation-verdict-error",
      );
      await expect(fixError).toContainText("Could not open the pull request");
      await expect(verdictError).toContainText("Could not save your verdict");

      // They were red alert boxes, the loudest things in the card.
      for (const notice of [fixError, verdictError]) {
        await expect(notice).toHaveAttribute("role", "alert");
        expect(await frameLook(notice)).toEqual(NO_FRAME);
      }
      expect(await panelsInsideTheCard(page)).toEqual([]);
    });

    test("a pull request asked for is a line with a mark and a link to its progress", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openAiReady(page, INCIDENT_PAGE, "codefix=act");
      const codeFix: Locator = remediationStep(page).getByTestId(
        "remediation-code-fix",
      );

      await codeFix.getByRole("button", { name: OPEN_FIX_PR }).click();

      await expect(codeFix).toHaveAttribute("data-offer", "InProgress");
      await expect(codeFix).toContainText(
        "A pull request that fixes the code is being written.",
      );
      expect(await frameLook(codeFix)).toEqual(NO_FRAME);
      // indigo-600: on its way, like a decision line that waits.
      expect(
        await codeFix
          .locator("svg")
          .first()
          .evaluate((icon: Element): string => {
            return window.getComputedStyle(icon).color;
          }),
      ).toBe("rgb(79, 70, 229)");
      await expect(
        codeFix.getByRole("link", { name: "View progress" }),
      ).toHaveAttribute("href", new RegExp(`${FIX_TASK_ID}$`));
      expect(await panelsInsideTheCard(page)).toEqual([]);
    });
  });

  test.describe("on a phone", () => {
    test.use({ viewport: { width: 390, height: 844 } });

    test("the card with a thread does not scroll sideways, and a message's text takes the full width", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(page, "thread=answered");
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      const answer: Locator = answers(page).first();
      const [mark, byline, body, sectionBox] = (await documentBoxes(page, [
        answer.locator(":scope > div").nth(0),
        answer.locator(":scope > div").nth(1),
        answer.locator(":scope > div").nth(2),
        section,
      ])) as [Box, Box, Box, Box];

      // Who and when sit beside the mark; what was said starts under it.
      expect(byline.x).toBeGreaterThan(mark.x + mark.width);
      expect(body.y).toBeGreaterThanOrEqual(mark.y + mark.height);
      expect(body.x).toBeCloseTo(sectionBox.x, 0);
      expect(body.width).toBeCloseTo(sectionBox.width, 0);
    });

    test("the composer keeps the picker and Send on one row, with the caption under them", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "ai=none");

      const [picker, send, caption, frame] = (await documentBoxes(page, [
        modePicker(page),
        sendButton(page),
        modeCaption(page),
        composerFrame(page),
      ])) as [Box, Box, Box, Box];

      expect(send.x).toBeGreaterThan(picker.x + picker.width);
      expect(
        Math.abs(picker.y + picker.height / 2 - (send.y + send.height / 2)),
      ).toBeLessThanOrEqual(3);
      expect(caption.y).toBeGreaterThanOrEqual(
        Math.max(picker.y + picker.height, send.y + send.height) - 1,
      );
      expect(caption.y + caption.height).toBeLessThanOrEqual(
        frame.y + frame.height,
      );
      // A keyboard hint is no use on a phone.
      await expect(conversation(page).getByText("to send")).toBeHidden();
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    });

    test("the status pill sits beside the title when it fits and under it, at the right edge, when it does not", async ({
      page,
    }: {
      page: Page;
    }) => {
      // "Completed" fits beside the Investigation step's title.
      let investigation: Locator = await openCardState(page, CARD_STATES[0]!);
      let [title, pill, section] = (await documentBoxes(page, [
        stepTitle(page, STEP_TITLES_AND_PILLS[0]!),
        stepPill(investigation, "investigation"),
        conversation(page),
      ])) as [Box, Box, Box];

      // One line: the title's 28px line, level with the step's mark.
      expect(title.height).toBeLessThanOrEqual(28);
      expect(pill.x).toBeGreaterThan(title.x + title.width);
      expect(pill.y).toBeLessThan(title.y + title.height);
      // At the card's content edge, not centred under the title.
      expect(pill.x + pill.width).toBeCloseTo(section.x + section.width, 0);

      /*
       * "Preparing report…" may not: then it goes under the title - still at
       * the card's right edge, as every card header's actions do - and never
       * to the left or the middle.
       */
      investigation = await openCardState(page, CARD_STATES[7]!);
      [title, pill, section] = (await documentBoxes(page, [
        stepTitle(page, STEP_TITLES_AND_PILLS[0]!),
        stepPill(investigation, "investigation"),
        conversation(page),
      ])) as [Box, Box, Box];

      // The title is never the one that gives way.
      expect(title.height).toBeLessThanOrEqual(28);
      expect(pill.x + pill.width).toBeCloseTo(section.x + section.width, 0);
      if (pill.y >= title.y + title.height) {
        expect(pill.x).toBeGreaterThan(title.x);
      } else {
        expect(pill.x).toBeGreaterThan(title.x + title.width);
      }
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    });
  });

  test("from sm up a message's text lines up under its author's name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConversation(page, "thread=answered");
    const answer: Locator = answers(page).first();
    const [mark, byline, body] = (await documentBoxes(page, [
      answer.locator(":scope > div").nth(0),
      answer.locator(":scope > div").nth(1),
      answer.locator(":scope > div").nth(2),
    ])) as [Box, Box, Box];

    expect(mark.width).toBeCloseTo(32, 0);
    expect(byline.x).toBeCloseTo(mark.x + mark.width + 12, 0);
    expect(body.x).toBeCloseTo(byline.x, 0);
    // The text starts straight under the name, beside the mark.
    expect(body.y).toBeLessThan(mark.y + mark.height);
    expect(body.y).toBeGreaterThanOrEqual(byline.y + byline.height - 1);
  });

  test.describe("in the dark theme", () => {
    test("the conversation uses the card's dark colours", async ({
      page,
    }: {
      page: Page;
    }) => {
      const section: Locator = await openConversation(
        page,
        "theme=dark&thread=answered",
      );

      // Light text on the dark card.
      expect(
        (
          await textLook(
            section.getByRole("heading", {
              level: 3,
              name: CONVERSATION_TITLE,
            }),
          )
        ).color,
      ).toBe("rgb(248, 250, 252)");

      // The composer is the card's surface with a slate frame, not a white box.
      const composer: { background: string; border: string } =
        await composerFrame(page).evaluate(
          (element: Element): { background: string; border: string } => {
            const style: CSSStyleDeclaration = window.getComputedStyle(element);
            return {
              background: style.backgroundColor,
              border: style.borderTopColor,
            };
          },
        );
      expect(composer).toEqual({
        background: "rgb(23, 32, 51)",
        border: "rgb(100, 116, 139)",
      });

      // OneUptime AI's mark stays the solid indigo sparkle.
      expect(
        await answers(page)
          .first()
          .locator("[aria-hidden='true']")
          .first()
          .evaluate((mark: Element): string => {
            return window.getComputedStyle(mark).backgroundColor;
          }),
      ).toBe(INDIGO_600);

      // The hairline above the section is a dark rule.
      expect(
        await section.evaluate((element: Element): string => {
          return window.getComputedStyle(element).borderTopColor;
        }),
      ).toBe("rgb(71, 85, 105)");
    });

    test("no responder's avatar stays a pale disc", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConversation(page, "theme=dark&thread=crowded");
      await showEarlier(page).click();
      await expect(questions(page)).toHaveCount(6);

      const grounds: Array<string> = await questions(page).evaluateAll(
        (items: Array<Element>): Array<string> => {
          return items.map((item: Element): string => {
            return window.getComputedStyle(
              item.querySelector("[aria-hidden='true']") as Element,
            ).backgroundColor;
          });
        },
      );

      expect(grounds).toHaveLength(6);
      for (const ground of grounds) {
        /*
         * Every tone's dark rule is a translucent wash of its hue. A tone
         * without one (lime was) keeps an opaque pastel: rgb(...), no alpha.
         */
        expect(ground).toMatch(/^rgba\(\d+, \d+, \d+, 0\.\d+\)$/);
      }
    });
  });

  test("moving to another incident never brings the previous thread along", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiReady(page, INCIDENT_PAGE, "thread=answered");
    await expect(questions(page)).toHaveCount(2);
    await composerBox(page).fill("A question for #1042 only");

    await referenceLink(summarySection(page), "#1017").click();

    await expect(page.getByRole("heading", { level: 1 })).toContainText(
      "Checkout API p95 latency above 2s",
    );
    await expect(page).toHaveURL(new RegExp(`${incidentPath(1017)}`));
    await selectOverviewTab(page, "Telemetry & AI");
    // #1017 was never investigated and nobody has asked about it.
    await expect(
      stepPillWords(investigationCard(page), "investigation"),
    ).toHaveText("Not investigated", { timeout: 30000 });
    await expect(questions(page)).toHaveCount(0);
    await expect(composerBox(page)).toHaveValue("");
    await expect(suggestions(page).first()).toHaveText(ROOT_CAUSE_SUGGESTION);
    await expect(investigationCard(page)).toHaveCount(1);

    await page.goBack();
    await selectOverviewTab(page, "Telemetry & AI");

    await expect(questions(page)).toHaveCount(2, { timeout: 30000 });
  });
});

/*
 * ---------------------------------------------------------------------------
 * The AI card as one line, when AI was off for the record (?ai=off-*)
 * ---------------------------------------------------------------------------
 * "When AI investigation and remediation are off, can we please collapse
 * this card into one simple line that says, 'AI investigation is off.
 * Here's why.' ... Then you can expand that card to see what more you can
 * do to enable AI." - the maintainer.
 *
 * When OneUptime AI neither investigated nor fixed the record because
 * something was off for it - automatic investigation (?ai=off-switch),
 * Enable AI (off-project), the AI rules (off-rules) or the minimum severity
 * (off-severity), with fixing off beside it (?fixing=) - the AI card is one
 * line: what is off and why, Ask OneUptime AI while AI is on, and a chevron
 * that opens what to turn on, where, and who can. The Remediation step
 * leaves saying why nothing was fixed to it. When fixing did something
 * (?fixing=acted), the card stays whole, with both its steps.
 */

const AI_OFF_TITLE: string = "AI investigation is off";
// Once what would have the next one investigated is on now.
const AI_WAS_OFF_TITLE: string = "AI investigation was off";
const PROJECT_AI_OFF_TITLE: string = "AI is off for this project";
// The chevron's name, and its tooltip: what it opens.
const WHAT_YOU_CAN_DO: string = "What you can do";
const INCIDENT_AI_SETTINGS_HREF: string = `${DASHBOARD}/incidents/ai/settings`;
const ALERT_AI_SETTINGS_HREF: string = `${DASHBOARD}/alerts/ai/settings`;
const AI_FEATURES_HREF: string = `${DASHBOARD}/settings/ai-features`;
// What opens ends with this: none of it reaches back to the record.
const INCIDENT_NOTE_WITH_ASK: string =
  "This applies to new incidents only, not to this one. You can still ask OneUptime AI about it.";
const INCIDENT_NOTE_AI_OFF: string =
  "This applies to new incidents only, not to this one.";
// Who can, each role named as the role picker draws it (#8520).
const WHO_CAN_CHANGE_INCIDENT_SETTINGS: string =
  "A Project Owner or Project Admin can make these changes in Incidents → AI → Settings.";
const WHO_CAN_CHANGE_INCIDENT_RULES: string =
  "A Project Owner or Project Admin, or someone who may edit AI rules, can change them in Incidents → AI → Settings.";
const WHO_CAN_TURN_AI_ON: string =
  "A Project Owner or someone with Manage Billing can turn AI on in Project Settings → AI → AI Features.";

interface AiOffStepRow {
  step: string | null;
  done: string | null;
  text: string;
}

interface AiOffLinkRow {
  text: string;
  href: string | null;
}

function aiOffLine(page: Page): Locator {
  return page.getByTestId("ai-off-summary");
}

// The AI card, folded: the line is its header and all it shows at rest.
function aiOffCard(page: Page): Locator {
  return page.getByTestId("card").filter({ has: aiOffLine(page) });
}

function aiOffTitle(page: Page): Locator {
  return aiOffLine(page).getByTestId("ai-off-summary-title");
}

function aiOffReason(page: Page): Locator {
  return aiOffLine(page).getByTestId("ai-off-summary-reason");
}

function aiOffToggle(page: Page): Locator {
  return aiOffLine(page).getByRole("button", {
    name: WHAT_YOU_CAN_DO,
    exact: true,
  });
}

function aiOffAsk(page: Page): Locator {
  return aiOffLine(page).getByRole("button", {
    name: CONVERSATION_TITLE,
    exact: true,
  });
}

function aiOffStepsPanel(page: Page): Locator {
  return aiOffLine(page).getByTestId("ai-off-summary-steps");
}

/*
 * What OneUptime AI is doing to fix the record: the AI card's second step
 * (block 43), which was a card of its own far down the page.
 */
function remediationCard(page: Page): Locator {
  return remediationStep(page);
}

/*
 * Opens every fix on the Remediation step, as a reader does: a fix reads as
 * the steps it went through (issue #5598), and each step with more to read
 * opens on its own press - the plan to its reasoning and each command, the
 * run to each command's output, the rollback to each undo - while Review
 * and approve opens the plan of a fix that waits, with Approve & Run under
 * it. One press at a time, read again after each: Review and approve and
 * the plan's own press open the same step. Waits for the first press.
 */
const FIX_OPENING_PRESSES: string =
  "[data-testid='remediation-fix-details-toggle'], [data-testid='remediation-fix-step-toggle']";

async function openEveryFix(page: Page): Promise<void> {
  const presses: Locator = remediationStep(page).locator(FIX_OPENING_PRESSES);
  await expect(presses.first()).toBeVisible({ timeout: 30000 });
  const closed: Locator = remediationStep(page).locator(
    FIX_OPENING_PRESSES.split(", ")
      .map((press: string): string => {
        return `${press}[aria-expanded='false']`;
      })
      .join(", "),
  );

  for (let round: number = 0; round < 50; round++) {
    const left: number = await closed.count();

    if (left === 0) {
      return;
    }

    await closed.first().click();
    await expect
      .poll(() => {
        return closed.count();
      })
      .toBeLessThan(left);
  }
}

async function openAiOffLine(
  page: Page,
  pagePath: string,
  query: string,
  title: string = AI_OFF_TITLE,
): Promise<Locator> {
  await openOnTab(page, pagePath, "telemetry-ai", query);
  await expect(aiOffLine(page).getByRole("heading", { level: 2 })).toHaveText(
    title,
    { timeout: 30000 },
  );
  // What happened sits above the card: measure only once it stops moving.
  await expectWhatHappenedSettled(page);
  return aiOffLine(page);
}

async function openAiOffSteps(page: Page): Promise<Locator> {
  await aiOffToggle(page).click();
  const steps: Locator = aiOffStepsPanel(page);
  await expect(steps).toBeVisible();
  return steps;
}

async function aiOffStepRows(page: Page): Promise<Array<AiOffStepRow>> {
  return aiOffLine(page)
    .getByTestId("ai-off-summary-step")
    .evaluateAll((items: Array<Element>): Array<AiOffStepRow> => {
      return items.map((item: Element): AiOffStepRow => {
        return {
          step: item.getAttribute("data-step"),
          done: item.getAttribute("data-done"),
          text: (item.textContent || "").trim(),
        };
      });
    });
}

async function aiOffLinkRows(page: Page): Promise<Array<AiOffLinkRow>> {
  return aiOffLine(page)
    .getByTestId("ai-off-summary-links")
    .getByRole("link")
    .evaluateAll((links: Array<Element>): Array<AiOffLinkRow> => {
      return links.map((link: Element): AiOffLinkRow => {
        return {
          text: (link.textContent || "").trim(),
          href: link.getAttribute("href"),
        };
      });
    });
}

function aiOffStep(
  key: string,
  text: string,
  isDone: boolean = false,
): AiOffStepRow {
  return { step: key, done: isDone ? "true" : "false", text };
}

// WCAG's relative luminance of an rgb()/rgba() colour, its alpha left out.
function relativeLuminance(color: string): number {
  const channels: Array<number> = (color.match(/[\d.]+/g) || [])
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

function contrastRatio(foreground: string, background: string): number {
  const first: number = relativeLuminance(foreground);
  const second: number = relativeLuminance(background);
  return (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05);
}

interface AiOffLineLook {
  // The surface the line is drawn on: the card's.
  surface: string;
  mark: string;
  texts: Array<{ name: string; color: string }>;
}

// The colours of the line and what it opened, and of the card under them.
async function aiOffLineLook(page: Page): Promise<AiOffLineLook> {
  return aiOffLine(page).evaluate((line: Element): AiOffLineLook => {
    const zeroAlpha: RegExp = /rgba\([^)]*,\s*0\)$/;
    let surface: string = "";
    let ancestor: Element | null = line;

    while (ancestor && !surface) {
      const background: string =
        window.getComputedStyle(ancestor).backgroundColor;

      if (background !== "transparent" && !zeroAlpha.test(background)) {
        surface = background;
      }

      ancestor = ancestor.parentElement;
    }

    const colorOf: (selector: string) => string = (
      selector: string,
    ): string => {
      const element: Element | null = line.querySelector(selector);
      return element ? window.getComputedStyle(element).color : "";
    };
    const mark: Element | null = line.querySelector(
      "[data-testid='ai-off-summary-mark']",
    );

    return {
      surface,
      mark: mark ? window.getComputedStyle(mark).backgroundColor : "",
      texts: [
        { name: "title", selector: "[data-testid='ai-off-summary-title']" },
        { name: "reason", selector: "[data-testid='ai-off-summary-reason']" },
        { name: "step", selector: "[data-testid='ai-off-summary-step'] p" },
        { name: "link", selector: "[data-testid='ai-off-summary-links'] a" },
        { name: "note", selector: "[data-testid='ai-off-summary-note']" },
        { name: "ask", selector: "[data-testid='ai-off-summary-ask']" },
      ].map(
        (entry: {
          name: string;
          selector: string;
        }): { name: string; color: string } => {
          return { name: entry.name, color: colorOf(entry.selector) };
        },
      ),
    };
  });
}

interface AiOffCase {
  name: string;
  query: string;
  title: string;
  reason: string;
  steps: Array<AiOffStepRow>;
  links: Array<AiOffLinkRow>;
  // Whether the line offers Ask OneUptime AI: only while AI is on.
  hasAsk: boolean;
  note: string;
}

const AI_OFF_CASES: ReadonlyArray<AiOffCase> = [
  {
    name: "automatic investigation was off when it was created (?ai=off-switch)",
    query: "ai=off-switch",
    title: AI_OFF_TITLE,
    reason:
      "“Investigate new incidents” was off when this incident was created.",
    steps: [
      aiOffStep("investigate-switch", "Turn on “Investigate new incidents”."),
      aiOffStep("fix-switch", "Turn on “Fix new incidents automatically”."),
    ],
    // Both switches are on one page: one link.
    links: [{ text: "Incident AI settings", href: INCIDENT_AI_SETTINGS_HREF }],
    hasAsk: true,
    note: INCIDENT_NOTE_WITH_ASK,
  },
  {
    name: "AI is off for the project (?ai=off-project)",
    query: "ai=off-project",
    title: PROJECT_AI_OFF_TITLE,
    reason: "OneUptime AI did not investigate or fix this incident.",
    steps: [
      aiOffStep("enable-ai", "Turn on “Enable AI”."),
      aiOffStep("investigate-switch", "Turn on “Investigate new incidents”."),
      aiOffStep("fix-switch", "Turn on “Fix new incidents automatically”."),
    ],
    links: [
      { text: "AI Features", href: AI_FEATURES_HREF },
      { text: "Incident AI settings", href: INCIDENT_AI_SETTINGS_HREF },
    ],
    hasAsk: false,
    note: INCIDENT_NOTE_AI_OFF,
  },
  {
    name: "it matched none of the AI rules that investigate (?ai=off-rules)",
    query: "ai=off-rules",
    title: AI_OFF_TITLE,
    reason: "This incident matched none of the AI rules that investigate.",
    // A rule that matches it investigates it and can fix it: one step.
    steps: [
      aiOffStep(
        "investigate-rules",
        "Add or change an AI rule so it matches incidents like this one.",
      ),
    ],
    links: [
      {
        text: "Incident AI rules",
        href: `${INCIDENT_AI_SETTINGS_HREF}#AiRules`,
      },
    ],
    hasAsk: true,
    note: INCIDENT_NOTE_WITH_ASK,
  },
  {
    name: "its severity was below the minimum (?ai=off-severity)",
    query: "ai=off-severity",
    title: AI_OFF_TITLE,
    reason:
      "This incident's severity was below the minimum for AI investigation.",
    steps: [
      aiOffStep(
        "minimum-severity",
        "Lower or clear the minimum severity for AI investigation.",
      ),
      aiOffStep("fix-switch", "Turn on “Fix new incidents automatically”."),
    ],
    // The minimum severity's card by its own name, then the page's switches.
    links: [
      {
        text: "Which incidents are investigated",
        href: `${INCIDENT_AI_SETTINGS_HREF}#WhichAreInvestigated`,
      },
      { text: "Incident AI settings", href: INCIDENT_AI_SETTINGS_HREF },
    ],
    hasAsk: true,
    note: INCIDENT_NOTE_WITH_ASK,
  },
];

test.describe("the AI card as one line when AI was off for the record (?ai=off-*)", () => {
  for (const scenario of AI_OFF_CASES) {
    test(`${scenario.name}: one line says what is off and why, closed`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openAiOffLine(page, INCIDENT_PATH, scenario.query, scenario.title);

      await expect(aiOffReason(page)).toHaveText(scenario.reason);
      await expect(aiOffToggle(page)).toHaveAttribute("aria-expanded", "false");
      await expect(aiOffToggle(page)).toHaveAttribute("title", WHAT_YOU_CAN_DO);
      await expect(aiOffStepsPanel(page)).toBeHidden();
      await expect(aiOffAsk(page)).toHaveCount(scenario.hasAsk ? 1 : 0);

      // One AI card, folded: no header, pill or anything the full card shows.
      await expect(aiOffCard(page)).toHaveCount(1);
      await expect(investigationCard(page)).toHaveCount(0);
      await expect(
        page.getByRole("heading", {
          level: 2,
          name: "OneUptime AI",
          exact: true,
        }),
      ).toHaveCount(0);
      await expect(stepPill(page, "investigation")).toHaveCount(0);
      await expect(stepPill(page, "remediation")).toHaveCount(0);
      await expect(page.getByTestId("investigation-not-started")).toHaveCount(
        0,
      );
      await expect(
        aiOffCard(page).getByRole("heading", {
          level: 3,
          name: WHAT_YOU_CAN_DO,
        }),
      ).toHaveCount(0);
      // Nobody has asked: no conversation until someone does.
      await expect(conversation(page)).toHaveCount(0);
      // The line says why nothing was fixed: no Remediation step.
      await expect(remediationCard(page)).toHaveCount(0);
      // Nothing in the header says AI is working on it.
      await expect(
        hero(page).getByRole("button", { name: "View full report" }),
      ).toHaveCount(0);
      // The region the header points at, settled, and no panel inside it.
      await expect(
        aiOffCard(page).locator("#ai-investigation"),
      ).toHaveAttribute("aria-busy", "false");
      await expect(aiOffCard(page).getByTestId("card")).toHaveCount(0);
      expect(await panelsInsideTheCard(page)).toEqual([]);
    });

    test(`${scenario.name}: its chevron opens what to turn on and where, and that it does not reach back`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openAiOffLine(page, INCIDENT_PATH, scenario.query, scenario.title);

      const steps: Locator = await openAiOffSteps(page);
      await expect(aiOffToggle(page)).toHaveAttribute("aria-expanded", "true");
      // The chevron names what it opens.
      expect(
        await steps.evaluate((element: Element): string => {
          return element.id;
        }),
      ).toBe(await aiOffToggle(page).getAttribute("aria-controls"));

      expect(await aiOffStepRows(page)).toEqual(scenario.steps);
      expect(await aiOffLinkRows(page)).toEqual(scenario.links);
      // A Project Owner may make every change: nobody to ask.
      await expect(steps.getByTestId("ai-off-summary-who")).toHaveCount(0);
      await expect(steps.getByTestId("ai-off-summary-note")).toHaveText(
        scenario.note,
      );
      // The line keeps saying what is off and why above it.
      await expect(aiOffTitle(page)).toHaveText(scenario.title);
      await expect(aiOffReason(page)).toHaveText(scenario.reason);
      expect(await panelsInsideTheCard(page)).toEqual([]);

      // And it closes again.
      await aiOffToggle(page).click();
      await expect(steps).toBeHidden();
      await expect(aiOffToggle(page)).toHaveAttribute("aria-expanded", "false");
    });
  }

  test("the chevron opens and closes from the keyboard, its focus ring kept", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch");

    await aiOffToggle(page).focus();
    await page.keyboard.press("Enter");
    await expect(aiOffStepsPanel(page)).toBeVisible();
    await expect(aiOffToggle(page)).toBeFocused();
    await page.keyboard.press("Space");
    await expect(aiOffStepsPanel(page)).toBeHidden();
    await expect(aiOffToggle(page)).toHaveAttribute("aria-expanded", "false");

    /*
     * The chevron is the line's first control and Ask OneUptime AI its
     * next, in the order the eye meets them on every width: Tab goes from
     * the chevron to Ask, and Shift+Tab back.
     */
    await aiOffToggle(page).focus();
    await page.keyboard.press("Tab");
    await expect(aiOffAsk(page)).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(aiOffToggle(page)).toBeFocused();
  });

  /*
   * The changes made in one place go together, with that place's link
   * under them: "Turn on Enable AI" over AI Features, the two switches over
   * the incident's AI settings - not every link in a row at the end, for
   * the reader to match to the steps.
   */
  for (const width of [1280, 390]) {
    test(`at ${width}px each place's link sits under the steps made there, lined up with their words (?ai=off-project)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await openAiOffLine(
        page,
        INCIDENT_PATH,
        "ai=off-project",
        PROJECT_AI_OFF_TITLE,
      );
      await openAiOffSteps(page);

      const groups: Locator = aiOffLine(page).getByTestId(
        "ai-off-summary-group",
      );
      await expect(groups).toHaveCount(2);
      const stepWords: (key: string) => Locator = (key: string): Locator => {
        return aiOffLine(page).locator(
          `[data-testid='ai-off-summary-step'][data-step='${key}'] p`,
        );
      };

      const [enableAi, aiFeatures, investigate, fix, settings] =
        (await documentBoxes(page, [
          stepWords("enable-ai"),
          groups.nth(0).getByRole("link", { name: "AI Features" }),
          stepWords("investigate-switch"),
          stepWords("fix-switch"),
          groups.nth(1).getByRole("link", { name: "Incident AI settings" }),
        ])) as [Box, Box, Box, Box, Box];

      // In reading order: Enable AI, its page, the two switches, theirs.
      expect(aiFeatures.y).toBeGreaterThanOrEqual(
        enableAi.y + enableAi.height - 1,
      );
      expect(investigate.y).toBeGreaterThanOrEqual(
        aiFeatures.y + aiFeatures.height,
      );
      expect(fix.y).toBeGreaterThanOrEqual(investigate.y + investigate.height);
      expect(settings.y).toBeGreaterThanOrEqual(fix.y + fix.height - 1);
      // Each link starts where the words of its steps do.
      expect(Math.abs(aiFeatures.x - enableAi.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(settings.x - fix.x)).toBeLessThanOrEqual(1);
      /*
       * A group stands apart from the next: more room between groups than
       * between the two switches in one.
       */
      expect(
        investigate.y - (aiFeatures.y + aiFeatures.height),
      ).toBeGreaterThan(fix.y - (investigate.y + investigate.height));
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    });
  }

  test("a click on what is off or on why opens it too, as a folded section's header does; Ask OneUptime AI does not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch");

    await aiOffTitle(page).click();
    await expect(aiOffStepsPanel(page)).toBeVisible();
    await expect(aiOffToggle(page)).toHaveAttribute("aria-expanded", "true");

    await aiOffReason(page).click();
    await expect(aiOffStepsPanel(page)).toBeHidden();
    await expect(aiOffToggle(page)).toHaveAttribute("aria-expanded", "false");

    // The pointer says the line opens.
    expect(
      await aiOffTitle(page).evaluate((element: Element): string => {
        return window.getComputedStyle(element).cursor;
      }),
    ).toBe("pointer");

    await aiOffAsk(page).click();
    await expect(composerBox(page)).toBeFocused();
    await expect(aiOffStepsPanel(page)).toBeHidden();
  });

  test("someone who may not change the switches is told who can, with no links (?role=member)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch&role=member");

    const steps: Locator = await openAiOffSteps(page);
    expect(await aiOffStepRows(page)).toEqual(AI_OFF_CASES[0]!.steps);
    await expect(steps.getByTestId("ai-off-summary-links")).toHaveCount(0);
    await expect(steps.getByRole("link")).toHaveCount(0);
    // Once, for both switches.
    await expect(
      steps.getByTestId("ai-off-summary-who").locator("p"),
    ).toHaveText([WHO_CAN_CHANGE_INCIDENT_SETTINGS]);
    await expect(steps.getByTestId("ai-off-summary-note")).toHaveText(
      INCIDENT_NOTE_WITH_ASK,
    );
  });

  test("someone who may not edit AI rules is told who can (?ai=off-rules&role=member)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-rules&role=member");

    const steps: Locator = await openAiOffSteps(page);
    await expect(steps.getByRole("link")).toHaveCount(0);
    await expect(
      steps.getByTestId("ai-off-summary-who").locator("p"),
    ).toHaveText([WHO_CAN_CHANGE_INCIDENT_RULES]);
  });

  test("someone who may not turn AI on is told who can, for Enable AI and for the switches (?ai=off-project&role=member)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(
      page,
      INCIDENT_PATH,
      "ai=off-project&role=member",
      PROJECT_AI_OFF_TITLE,
    );

    const steps: Locator = await openAiOffSteps(page);
    await expect(steps.getByRole("link")).toHaveCount(0);
    await expect(
      steps.getByTestId("ai-off-summary-who").locator("p"),
    ).toHaveText([WHO_CAN_TURN_AI_ON, WHO_CAN_CHANGE_INCIDENT_SETTINGS]);
    await expect(steps.getByTestId("ai-off-summary-note")).toHaveText(
      INCIDENT_NOTE_AI_OFF,
    );
  });

  test("switches turned on since are said done, and the line says AI investigation was off for this incident (?switches=on)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(
      page,
      INCIDENT_PATH,
      "ai=off-switch&switches=on",
      AI_WAS_OFF_TITLE,
    );

    await expect(aiOffReason(page)).toHaveText(
      "“Investigate new incidents” was off when this incident was created.",
    );
    const steps: Locator = await openAiOffSteps(page);
    expect(await aiOffStepRows(page)).toEqual([
      aiOffStep(
        "investigate-switch",
        "“Investigate new incidents” is on now.",
        true,
      ),
      aiOffStep(
        "fix-switch",
        "“Fix new incidents automatically” is on now.",
        true,
      ),
    ]);
    // Nothing left to change: no link, nobody to ask.
    await expect(steps.getByTestId("ai-off-summary-links")).toHaveCount(0);
    await expect(steps.getByTestId("ai-off-summary-who")).toHaveCount(0);
    // And it still does not reach back.
    await expect(steps.getByTestId("ai-off-summary-note")).toHaveText(
      INCIDENT_NOTE_WITH_ASK,
    );
  });

  test("AI turned on for the project since: it was off when this incident was created, and Ask OneUptime AI is back (?ai=off-project&switches=on)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(
      page,
      INCIDENT_PATH,
      "ai=off-project&switches=on",
      AI_WAS_OFF_TITLE,
    );

    await expect(aiOffReason(page)).toHaveText(
      "AI was off for this project when this incident was created.",
    );
    await expect(aiOffAsk(page)).toBeVisible();
    await openAiOffSteps(page);
    expect(await aiOffStepRows(page)).toEqual([
      aiOffStep("enable-ai", "“Enable AI” is on now.", true),
    ]);
    expect(await aiOffLinkRows(page)).toEqual([]);
  });

  test("a reason read from today's settings, none recorded, says how things are now (?decided=now)", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [query, reason] of [
      ["ai=off-switch&decided=now", "“Investigate new incidents” is off."],
      [
        "ai=off-rules&decided=now",
        "This incident matches none of the AI rules that investigate.",
      ],
      [
        "ai=off-severity&decided=now",
        "This incident's severity is below the minimum for AI investigation.",
      ],
    ] as Array<[string, string]>) {
      await openAiOffLine(page, INCIDENT_PATH, query);
      await expect(aiOffReason(page)).toHaveText(reason);
    }
  });

  test("the one AI rule that matched only investigates: set it to fix too, on the same link (?ai=off-rules&fixing=rules-investigate)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(
      page,
      INCIDENT_PATH,
      "ai=off-rules&fixing=rules-investigate",
    );

    await openAiOffSteps(page);
    expect(await aiOffStepRows(page)).toEqual([
      aiOffStep(
        "investigate-rules",
        "Add or change an AI rule so it matches incidents like this one.",
      ),
      aiOffStep(
        "fix-rules",
        "Set AI rule “Checkout investigations” to fix too, or add a rule that does.",
      ),
    ]);
    expect(await aiOffLinkRows(page)).toEqual([
      {
        text: "Incident AI rules",
        href: `${INCIDENT_AI_SETTINGS_HREF}#AiRules`,
      },
    ]);
  });

  test("nothing recorded about fixing, as for an incident from before: still one line, asking only for the investigation (?fixing=none)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch&fixing=none");

    await openAiOffSteps(page);
    expect(await aiOffStepRows(page)).toEqual([
      aiOffStep("investigate-switch", "Turn on “Investigate new incidents”."),
    ]);
    await expect(remediationCard(page)).toHaveCount(0);
  });

  test("when fixing did something, both cards stay whole (?fixing=acted)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=off-switch&fixing=acted",
    );

    const investigation: Locator = investigationCard(page);
    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Not investigated",
      { timeout: 30000 },
    );
    await expect(remediationCard(page)).toBeVisible({ timeout: 30000 });
    await expect(remediationCard(page)).toContainText("prod-eu-west-1");
    /*
     * The card words why itself (InvestigationNotStartedWords, #6656), not
     * in the server's English ("Automatic incident investigation was off at
     * creation"): the same title the folded line has.
     */
    await expect(
      investigation.getByRole("heading", {
        level: 3,
        name: AI_WAS_OFF_TITLE,
        exact: true,
      }),
    ).toBeVisible();
    await expect(
      investigation.getByText(
        "Automatic incident investigation was off at creation",
      ),
    ).toHaveCount(0);
    // The full card, closed by its conversation, and no line.
    await expect(
      investigation.getByTestId("investigation-conversation"),
    ).toHaveCount(1);
    await expect(aiOffLine(page)).toHaveCount(0);
  });

  /*
   * The server sends the severity names beside its English (#6656): the
   * whole card says the rule with its minimum, then the record's own
   * severity, in the reader's language - never the server's sentence.
   */
  for (const { name, path, query, title, description, serverWords } of [
    {
      name: "an incident, in English",
      path: INCIDENT_PATH,
      query: "ai=off-severity&fixing=acted",
      title: "Severity was below the minimum for AI investigation",
      description:
        "OneUptime AI investigates only the incidents with a severity of SEV-1 or higher, and this one's severity was SEV-2.",
      serverWords:
        "did not meet the minimum severity for AI investigation (SEV-1)",
    },
    {
      name: "an alert, in German",
      path: ALERT_PATH,
      query: "ai=off-severity&fixing=acted&lang=de",
      title: "Der Schweregrad lag unter dem Mindestwert für KI-Untersuchungen",
      description:
        "OneUptime AI untersucht nur Warnungen mit dem Schweregrad Critical oder höher, und diese Warnung hatte den Schweregrad High.",
      serverWords:
        "did not meet the minimum severity for AI investigation (Critical)",
    },
  ]) {
    test(`the whole card names the severity and the minimum for ${name} (?ai=off-severity&fixing=acted)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openOnTab(page, path, "telemetry-ai", query);

      const notStarted: Locator = page.getByTestId("investigation-not-started");
      await expect(notStarted).toBeVisible({ timeout: 30000 });
      await expect(
        notStarted.getByRole("heading", { level: 3, name: title, exact: true }),
      ).toBeVisible();
      await expect(
        notStarted.getByText(description, { exact: true }),
      ).toBeVisible();
      await expect(notStarted.getByText(serverWords)).toHaveCount(0);
    });
  }

  test("Ask OneUptime AI on the line opens the conversation in the same card, its box focused, and the line stays", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch");
    await expect(conversation(page)).toHaveCount(0);

    await aiOffAsk(page).click();

    await expect(
      conversation(page).getByRole("heading", {
        level: 3,
        name: CONVERSATION_TITLE,
      }),
    ).toBeVisible();
    await expect(composerBox(page)).toBeFocused();
    // In the folded card, under the line, which no longer offers it.
    await expect(
      aiOffCard(page).getByTestId("investigation-conversation"),
    ).toHaveCount(1);
    await expect(aiOffAsk(page)).toHaveCount(0);
    await expect(aiOffTitle(page)).toHaveText(AI_OFF_TITLE);
    await expectAbove(
      aiOffLine(page),
      conversation(page),
      "the conversation opens under the line",
    );
    await expect(suggestions(page).first()).toHaveText(ROOT_CAUSE_SUGGESTION);

    // A question being typed survives opening and closing the fold.
    await composerBox(page).fill("Why was this incident not investigated?");
    await openAiOffSteps(page);
    await aiOffToggle(page).click();
    await expect(composerBox(page)).toHaveValue(
      "Why was this incident not investigated?",
    );
    expect(await panelsInsideTheCard(page)).toEqual([]);
  });

  test("a conversation someone already started shows under the line by itself, with no Ask on the line (?thread=answered)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch&thread=answered");

    await expect(questions(page)).toHaveCount(2, { timeout: 30000 });
    await expect(aiOffAsk(page)).toHaveCount(0);
    await expect(
      aiOffCard(page).getByTestId("investigation-conversation"),
    ).toHaveCount(1);
    await expectAbove(
      aiOffLine(page),
      conversation(page),
      "the thread runs under the line",
    );
    await expect(remediationCard(page)).toHaveCount(0);
  });

  test("the alert page folds its AI card the same way, in an alert's words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, ALERT_PATH, "ai=off-switch");

    await expect(aiOffReason(page)).toHaveText(
      "“Investigate new alerts” was off when this alert was created.",
    );
    await expect(aiOffAsk(page)).toBeVisible();
    const steps: Locator = await openAiOffSteps(page);
    expect(await aiOffStepRows(page)).toEqual([
      aiOffStep("investigate-switch", "Turn on “Investigate new alerts”."),
      aiOffStep("fix-switch", "Turn on “Fix new alerts automatically”."),
    ]);
    expect(await aiOffLinkRows(page)).toEqual([
      { text: "Alert AI settings", href: ALERT_AI_SETTINGS_HREF },
    ]);
    await expect(steps.getByTestId("ai-off-summary-note")).toHaveText(
      "This applies to new alerts only, not to this one. You can still ask OneUptime AI about it.",
    );
    await expect(remediationCard(page)).toHaveCount(0);
    await expect(investigationCard(page)).toHaveCount(0);
    expect(await panelsInsideTheCard(page)).toEqual([]);
  });

  test("an alert that matched none of the AI rules links to the alert AI rules", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openAiOffLine(page, ALERT_PATH, "ai=off-rules");

    await expect(aiOffReason(page)).toHaveText(
      "This alert matched none of the AI rules that investigate.",
    );
    await openAiOffSteps(page);
    expect(await aiOffLinkRows(page)).toEqual([
      { text: "Alert AI rules", href: `${ALERT_AI_SETTINGS_HREF}#AiRules` },
    ]);
  });

  test("an episode has no AI card to fold", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_EPISODE_PAGE, "ai=off-switch");

    await expect(aiOffLine(page)).toHaveCount(0);
    await expect(investigationCard(page)).toHaveCount(0);
  });

  /*
   * The same order on every width, the order Tab meets them: what is off
   * with the chevron at its end, why under it, and Ask OneUptime AI under
   * why - Ask no longer sits between the title and the chevron on a wide
   * card, before the chevron in tab order while a phone drew it last.
   */
  test("at 1280px what is off and the chevron share the first row, why runs under them, and Ask OneUptime AI under why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch");

    const [title, ask, toggle, reason, line] = (await documentBoxes(page, [
      aiOffTitle(page),
      aiOffAsk(page),
      aiOffToggle(page),
      aiOffReason(page),
      aiOffLine(page),
    ])) as [Box, Box, Box, Box, Box];

    expect(Math.abs(centreOf(toggle) - centreOf(title))).toBeLessThanOrEqual(2);
    expect(toggle.x).toBeGreaterThan(title.x);
    // The chevron ends where the line does, as a card that opens has it.
    expect(line.x + line.width - (toggle.x + toggle.width)).toBeLessThanOrEqual(
      8,
    );
    // Why runs under them, from where the title starts.
    expect(reason.y).toBeGreaterThanOrEqual(title.y + title.height - 1);
    expect(Math.abs(reason.x - title.x)).toBeLessThanOrEqual(1);
    // Ask follows why, its words lined up with why's.
    expect(ask.y).toBeGreaterThanOrEqual(reason.y + reason.height - 1);
    expect(
      Math.abs(
        (await documentBox(aiOffAsk(page).locator("svg").first())).x - reason.x,
      ),
    ).toBeLessThanOrEqual(1);
  });

  test("on a 390px phone the chevron keeps the title's row and Ask OneUptime AI follows why, nothing past the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-switch");

    const [title, ask, toggle, reason, cardBox] = (await documentBoxes(page, [
      aiOffTitle(page),
      aiOffAsk(page),
      aiOffToggle(page),
      aiOffReason(page),
      aiOffCard(page),
    ])) as [Box, Box, Box, Box, Box];

    expect(Math.abs(centreOf(toggle) - centreOf(title))).toBeLessThanOrEqual(2);
    expect(toggle.x).toBeGreaterThan(title.x);
    // Ask comes after why, its words lined up with why's.
    expect(ask.y).toBeGreaterThanOrEqual(reason.y + reason.height - 1);
    expect(
      Math.abs(
        (await documentBox(aiOffAsk(page).locator("svg").first())).x - reason.x,
      ),
    ).toBeLessThanOrEqual(1);

    await openAiOffSteps(page);
    for (const part of [
      title,
      ask,
      toggle,
      reason,
      await documentBox(aiOffStepsPanel(page)),
    ]) {
      expect(part.x).toBeGreaterThanOrEqual(cardBox.x);
      expect(part.x + part.width).toBeLessThanOrEqual(
        cardBox.x + cardBox.width,
      );
    }
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  /*
   * "Which incidents are investigated" wraps in a phone's card: its arrow
   * ends the name, on its last line right after its last word, rather than
   * sitting alone at the card's far edge.
   */
  test("on a 390px phone a link's arrow follows its last word, wherever the name wraps", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openAiOffLine(page, INCIDENT_PATH, "ai=off-severity");
    await openAiOffSteps(page);

    const links: Locator = aiOffLine(page)
      .getByTestId("ai-off-summary-links")
      .getByRole("link");
    await expect(links).toHaveCount(2);

    for (const index of [0, 1]) {
      const placement: { gap: number; onLastLine: boolean } = await links
        .nth(index)
        .evaluate((link: Element): { gap: number; onLastLine: boolean } => {
          // The name's own text, without the no-break space after it.
          const range: Range = document.createRange();
          range.selectNodeContents(link.firstChild as Node);
          const lines: Array<DOMRect> = Array.from(range.getClientRects());
          const last: DOMRect = lines[lines.length - 1] as DOMRect;
          const arrow: DOMRect = (
            link.querySelector(
              "[data-testid='ai-off-summary-link-arrow']",
            ) as Element
          ).getBoundingClientRect();

          return {
            gap: arrow.left - last.right,
            onLastLine: arrow.top < last.bottom && arrow.bottom > last.top,
          };
        });

      expect(placement.onLastLine).toBe(true);
      // Only the no-break space between them.
      expect(placement.gap).toBeGreaterThanOrEqual(0);
      expect(placement.gap).toBeLessThanOrEqual(8);
    }
  });

  for (const theme of ["light", "dark"]) {
    for (const width of [1280, 390]) {
      test(`in the ${theme} theme at ${width}px every word on the line reads on the card, and the line draws no panel`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 900 });
        await openAiOffLine(
          page,
          INCIDENT_PATH,
          `ai=off-severity${theme === "dark" ? "&theme=dark" : ""}`,
        );
        await screenshotElement(
          aiOffCard(page),
          `incident-ai-off-line-${width}-${theme}`,
        );

        await openAiOffSteps(page);
        const look: AiOffLineLook = await aiOffLineLook(page);
        const surfaceLuminance: number = relativeLuminance(look.surface);

        // The card's own surface: white, or the dark card.
        if (theme === "dark") {
          expect(surfaceLuminance).toBeLessThan(0.05);
          // The mark is a quiet tile on it, not a light square.
          expect(relativeLuminance(look.mark)).toBeLessThan(0.1);
        } else {
          expect(surfaceLuminance).toBeGreaterThan(0.9);
        }

        for (const text of look.texts) {
          expect({
            text: text.name,
            readable: contrastRatio(text.color, look.surface) >= 4.5,
          }).toEqual({ text: text.name, readable: true });
        }

        expect(await panelsInsideTheCard(page)).toEqual([]);
        await expectNoSidewaysScroll(page, { tolerance: 1 });
        await screenshotElement(
          aiOffCard(page),
          `incident-ai-off-line-${width}-${theme}-open`,
        );
      });
    }
  }

  /*
   * "KI ist für dieses Projekt ausgeschaltet" takes two lines in a phone's
   * card: its lines stay close, and the chevron stays level with the first
   * one rather than dropping between them.
   */
  test("on a 390px phone a title that wraps keeps its lines close and its chevron level with its first line (?ai=off-project&lang=de)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openAiOffLine(
      page,
      INCIDENT_PATH,
      "ai=off-project&lang=de",
      "KI ist für dieses Projekt ausgeschaltet",
    );

    const title: Box = await documentBox(aiOffTitle(page));
    const toggle: Locator = aiOffLine(page).getByRole("button", {
      name: "Was Sie tun können",
      exact: true,
    });
    const [chevron, mark] = (await documentBoxes(page, [
      toggle,
      aiOffLine(page).getByTestId("ai-off-summary-mark"),
    ])) as [Box, Box];
    const lineHeight: string = await aiOffTitle(page).evaluate(
      (element: Element): string => {
        return window.getComputedStyle(element).lineHeight;
      },
    );

    // Two lines of 24px, inside the 2px above and under one.
    expect(lineHeight).toBe("24px");
    expect(title.height).toBeGreaterThanOrEqual(2 * 24);
    expect(title.height).toBeLessThanOrEqual(2 * 24 + 4 + 1);
    // The chevron and the mark start where the title does.
    expect(Math.abs(chevron.y - title.y)).toBeLessThanOrEqual(1);
    expect(Math.abs(mark.y - title.y)).toBeLessThanOrEqual(1);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  for (const width of [1280, 390]) {
    test(`reads in German at ${width}px (?lang=de)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await openAiOffLine(
        page,
        INCIDENT_PATH,
        "ai=off-switch&lang=de",
        "KI-Untersuchung ist aus",
      );

      await expect(aiOffReason(page)).toHaveText(
        "„Neue Vorfälle untersuchen“ war ausgeschaltet, als dieser Vorfall erstellt wurde.",
      );
      const toggle: Locator = aiOffLine(page).getByRole("button", {
        name: "Was Sie tun können",
        exact: true,
      });
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
      await toggle.click();

      expect(await aiOffStepRows(page)).toEqual([
        aiOffStep(
          "investigate-switch",
          "Schalten Sie „Neue Vorfälle untersuchen“ ein.",
        ),
        aiOffStep(
          "fix-switch",
          "Schalten Sie „Neue Vorfälle automatisch beheben“ ein.",
        ),
      ]);
      expect(await aiOffLinkRows(page)).toEqual([
        {
          text: "KI-Einstellungen für Vorfälle",
          href: INCIDENT_AI_SETTINGS_HREF,
        },
      ]);
      await expect(
        aiOffStepsPanel(page).getByTestId("ai-off-summary-note"),
      ).toHaveText(
        "Das gilt nur für neue Vorfälle, nicht für diesen. Sie können OneUptime AI trotzdem dazu befragen.",
      );

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await screenshotElement(
        aiOffCard(page),
        `incident-ai-off-line-${width}-de-open`,
      );
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Incident and alert overview
 * ---------------------------------------------------------------------------
 */

async function expectHero(page: Page, eventPage: EventPage): Promise<void> {
  const header: Locator = hero(page);
  // Which record it is, the page's own heading says; the header never again.
  await expect(header.getByText(eventPage.title)).toHaveCount(0);
  await expect(header.getByText(eventPage.identifier)).toHaveCount(0);
  if (eventPage.severity) {
    await expectRenderedText(heroChips(page), eventPage.severity);
  }
  await expectHeroDuration(header, eventPage.duration);
  expect(await stripStates(page)).toEqual(eventPage.states);
  // The state it is in is the strip's to say, on a header this wide.
  await expect(header.getByTestId("event-header-state")).toBeHidden();
  expect(await heroFacts(header)).toEqual(eventPage.facts);
}

async function expectRightColumn(
  page: Page,
  eventPage: EventPage,
): Promise<void> {
  const feed: Box = await documentBox(card(page, eventPage.feed));
  let previousBottom: number = -1;
  for (const heading of eventPage.rightColumn) {
    const rightCard: Locator = card(page, heading);
    await expect(rightCard).toBeVisible();
    const box: Box = await documentBox(rightCard);
    expect(box.x, `${heading} sits beside the feed`).toBeGreaterThanOrEqual(
      feed.x + feed.width,
    );
    expect(box.y, `${heading} order`).toBeGreaterThan(previousBottom);
    previousBottom = box.y + box.height - 1;

    /*
     * Narrow column: the title and what the card offers share the first
     * line, and the description runs under both, across the card's width.
     */
    await expect(rightCard.getByTestId("card-header")).toHaveAttribute(
      "data-header-layout",
      "stacked",
    );
  }
  const details: Locator = card(page, eventPage.detailsCard);
  await expect(
    details
      .getByTestId("card-header-actions")
      .getByRole("button", { name: "Edit" }),
  ).toBeVisible();
  // "Why are edit buttons not on the right?" On the title's line, at the right.
  await expectHeaderActionsOnTheRight(
    details,
    `${eventPage.detailsCard}'s Edit`,
    { onTitleLine: true },
  );
  expect(await detailLabels(details)).toEqual(eventPage.detailLabels);

  /*
   * The record's ID is not a field of the card any more: it is the small
   * line the card ends with - "ID", the ID's first characters, and a copy
   * button - with the whole ID in its text, clipped in the narrow column.
   */
  const idLine: Locator = details.getByTestId("detail-id-line");
  const idValue: Locator = idLine.getByTestId("detail-id-value");
  await expect(idLine).toBeVisible();
  await expect(idLine.getByTestId("detail-id-label")).toHaveText("ID");
  await expect(idValue).toHaveText(eventPage.recordId);
  await expect(
    idLine.getByRole("button", { name: "Copy ID to clipboard" }),
  ).toBeVisible();
  const idWidths: { shown: number; whole: number } = await idValue.evaluate(
    (element: HTMLElement): { shown: number; whole: number } => {
      return { shown: element.clientWidth, whole: element.scrollWidth };
    },
  );
  expect(idWidths.shown, "the ID shows only its start").toBeLessThan(
    idWidths.whole,
  );
  expect(idWidths.shown, "about nine characters wide").toBeLessThan(90);
  await expectAbove(
    details.locator("label").last(),
    idLine,
    "the ID line ends the card",
  );

  /*
   * "Can you also show created along the same lines as ID so it doesn't
   * take space up top." When the record was created is not a row of the
   * card: it follows the ID on the same small line - "Created by Jordan
   * Patel · Sep 10" where the record names who created it (#10290) - and
   * moves under the ID - whole - only when the narrow column has no room
   * for both.
   */
  const recordLine: Locator = details.getByTestId("detail-record-line");
  const createdTestId: string = eventPage.recordCreatedBy
    ? "detail-created-by"
    : "detail-created-at";
  const created: Locator = recordLine.getByTestId(createdTestId);
  await expect(recordLine).toContainText("ID");
  expect(await detailLabels(details)).not.toContain("Created At");
  await expect(created.getByTestId(`${createdTestId}-label`)).toHaveText(
    eventPage.recordCreatedBy
      ? `Created by ${eventPage.recordCreatedBy}`
      : "Created",
  );
  await expect(
    created.getByTestId(
      eventPage.recordCreatedBy
        ? "detail-created-by-at"
        : "detail-created-at-value",
    ),
  ).toHaveText(eventPage.recordCreated);
  // Said once: the line has one piece for when it was created.
  await expect(
    recordLine.getByTestId(
      eventPage.recordCreatedBy ? "detail-created-at" : "detail-created-by",
    ),
  ).toHaveCount(0);
  const [lineBox, idBox, createdBox] = (await documentBoxes(page, [
    recordLine,
    idLine,
    created,
  ])) as [Box, Box, Box];
  if (idBox.width + createdBox.width + 16 <= lineBox.width) {
    expect(
      Math.abs(
        createdBox.y + createdBox.height / 2 - (idBox.y + idBox.height / 2),
      ),
      "Created sits level with the ID when both fit",
    ).toBeLessThanOrEqual(2);
    expect(createdBox.x, "after the ID").toBeGreaterThan(idBox.x + idBox.width);
  } else {
    expect(createdBox.y, "under the ID, whole").toBeGreaterThanOrEqual(
      idBox.y + idBox.height - 1,
    );
    expect(
      Math.abs(createdBox.x - idBox.x),
      "flush with the ID",
    ).toBeLessThanOrEqual(1);
  }
  // Inside the card, under its last field.
  expect(createdBox.x + createdBox.width).toBeLessThanOrEqual(
    lineBox.x + lineBox.width + 1,
  );
  await expectAbove(
    details.locator("label").last(),
    created,
    "Created is on the line under the fields",
  );
}

test.describe("incident and alert overview", () => {
  for (const eventPage of [INCIDENT_PAGE, ALERT_PAGE]) {
    test(`${eventPage.name} hero shows its severity, how long, its way through the states and its facts`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      await expect(sideMenu(page)).toBeVisible();
      await expectHero(page, eventPage);
      /*
       * Resolved: no forward state actions left. An alert still offers to
       * declare an incident and add a note; an incident offers Post Update.
       */
      const actions: Locator = heroActions(page);
      if (eventPage === ALERT_PAGE) {
        await expect(actions.getByRole("button")).toHaveText([
          DECLARE_INCIDENT,
          "Add Note",
        ]);
      } else {
        await expect(actions.getByRole("button")).toHaveText(["Post Update"]);
        await expect(
          hero(page).getByRole("button", { name: DECLARE_INCIDENT }),
        ).toHaveCount(0);
        await expect(
          page.locator(`#${DECLARE_INCIDENT_BUTTON_ID}`),
        ).toHaveCount(0);
      }
      // The strip under the top row, and the facts under it.
      await expectAbove(
        heroChips(page),
        stateStrip(page),
        "the top row before the strip",
      );
      await expectAbove(
        stateStrip(page),
        hero(page).getByTestId("event-status-facts"),
        "the strip before the facts",
      );
      await expectNoErrorStates(page);
    });

    test(`${eventPage.name} hero stands right over what the tab shows, with no card of times between`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      await expectAbove(
        hero(page),
        whatHappenedCard(page),
        "hero before What happened",
      );
      await expect(
        page.getByRole("group", { name: /times|timing/i }),
      ).toHaveCount(0);
      await selectOverviewTab(page, "Telemetry & AI");
      await expectAbove(
        hero(page),
        investigationCard(page),
        "hero before the AI card",
      );
    });

    test(`${eventPage.name} leads Overview & Timeline with What happened and keeps details in the right column`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      await expectAbove(
        whatHappenedCard(page),
        card(page, eventPage.feed),
        "What happened before the feed",
      );
      const [whatHappened, feed] = (await documentBoxes(page, [
        whatHappenedCard(page),
        card(page, eventPage.feed),
      ])) as [Box, Box];
      expect(Math.abs(whatHappened.x - feed.x)).toBeLessThanOrEqual(1);
      await expectRightColumn(page, eventPage);

      await selectOverviewTab(page, "Telemetry & AI");
      await expect(investigationCard(page)).toBeVisible();
    });

    test(`${eventPage.name} copies the whole ID from the details card's ID line`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.addInitScript((): void => {
        Object.defineProperty(navigator, "clipboard", {
          configurable: true,
          value: {
            writeText: async (text: string): Promise<void> => {
              (window as unknown as { __copiedText?: string }).__copiedText =
                text;
            },
          },
        });
      });
      await openReady(page, eventPage);

      const idLine: Locator = card(page, eventPage.detailsCard).getByTestId(
        "detail-id-line",
      );
      const copiedText: () => Promise<string> = async (): Promise<string> => {
        return page.evaluate((): string => {
          return (
            (window as unknown as { __copiedText?: string }).__copiedText || ""
          );
        });
      };

      // Hovering the clipped ID shows all of it.
      await idLine.getByTestId("detail-id-value").hover();
      await expect(page.getByRole("tooltip")).toHaveText(eventPage.recordId);

      await idLine
        .getByRole("button", { name: "Copy ID to clipboard" })
        .click();
      await expect.poll(copiedText).toBe(eventPage.recordId);
      await expect(idLine.getByRole("status")).toHaveText(
        "Copied to clipboard",
      );
    });
  }

  test("alert-overview gives its creation time to the second on hover", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE);

    const created: Locator = card(page, ALERT_PAGE.detailsCard).getByTestId(
      "detail-created-at-value",
    );

    await expect(created).toHaveText("Sep 14, 2026, 6:06 PM UTC");
    await expect(created).toHaveAttribute(
      "datetime",
      "2026-09-14T18:06:00.000Z",
    );
    await created.hover();
    await expect(page.getByRole("tooltip")).toHaveText(
      "Sep 14, 2026, 6:06:00 PM UTC",
    );
  });

  /*
   * Which monitors it is about is said once (#22021): by Affected Resources,
   * at the top of the column beside the feed. A window with no room for that
   * column has it under the whole feed, and the header names them there.
   */
  for (const { eventPage, label, monitors } of [
    {
      eventPage: INCIDENT_PAGE,
      label: "Monitors",
      monitors: [
        { name: "Checkout API p95 latency", id: uuid("70000000", 1) },
        { name: "Orders DB connection pool", id: uuid("70000000", 2) },
      ],
    },
    {
      eventPage: ALERT_PAGE,
      label: "Monitor",
      monitors: [
        { name: "Payment webhook error rate", id: uuid("70000000", 3) },
      ],
    },
  ]) {
    test(`${eventPage.name} names what it is about once: beside the feed, or in the header of a window with one column`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      const inTheHeader: Locator = hero(page).getByTestId("event-status-facts");
      const inTheColumn: Locator = card(page, "Affected Resources");

      for (const monitor of monitors) {
        await expect(
          inTheHeader.getByRole("link", { name: monitor.name }),
        ).toHaveCount(0);
        await expect(
          inTheColumn.getByRole("link", { name: monitor.name }),
        ).toHaveAttribute("href", `${DASHBOARD}/monitors/${monitor.id}`);
      }

      await page.setViewportSize({ width: 1279, height: 900 });
      for (const monitor of monitors) {
        await expect(
          inTheHeader.getByRole("link", { name: monitor.name }),
        ).toHaveAttribute("href", `${DASHBOARD}/monitors/${monitor.id}`);
      }
      expect(await heroFacts(hero(page))).toContainEqual({
        label,
        value: monitors
          .map((monitor: { name: string }): string => {
            return monitor.name;
          })
          .join(", "),
      });
      // The column really is under the feed there.
      await expectAbove(
        card(page, eventPage.feed),
        inTheColumn,
        "the feed before Affected Resources",
      );
    });
  }

  test("alert hero links its episode", async ({ page }: { page: Page }) => {
    await openReady(page, ALERT_PAGE);
    const episode: Locator = hero(page)
      .getByTestId("event-status-facts")
      .getByRole("link", { name: "Payment webhook failures — Sep 14" });
    await expect(episode).toHaveAttribute("href", ALERT_EPISODE_PATH);
    await episode.click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      ALERT_EPISODE_PAGE.pageTitle,
    );
  });

  test("?state=ongoing: Resolve from the hero refreshes the incident in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=ongoing");

    const actions: Locator = page.getByRole("group", { name: "Event actions" });
    await expect(actions.getByRole("button")).toHaveText([
      "Resolve",
      "Post Update",
    ]);
    await expectRenderedText(heroChips(page), "SEV-2");
    await expectHeroDuration(
      hero(page),
      `Ongoing for ${withUnit(19, "minutes")}`,
    );
    // The state ahead of it is a name, and nothing is said of it yet.
    expect(await stripStates(page)).toEqual([
      INCIDENT_PAGE.states[0],
      { ...INCIDENT_PAGE.states[1], standing: "current" },
      { name: "Resolved", standing: "upcoming" },
    ]);

    const incidentReadsBefore: number = (await fixture(page)).getItemRequests
      .length;
    await watchForSkeleton(page);
    await page.locator("#incident-resolve-btn").click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Resolve Incident",
    });
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText(
      "This marks the incident as resolved on the incident timeline.",
    );
    /*
     * A confirm: whether subscribers hear about it, then the note and the
     * root cause a resolve asks for (#7765), each folded - no editor open.
     */
    await expect(
      dialog.getByRole("checkbox", { name: "Notify Status Page Subscribers" }),
    ).toBeChecked();
    for (const folded of ["Add a public note", "Add the root cause"]) {
      await expect(
        dialog.getByRole("button", { name: folded }),
      ).toHaveAttribute("aria-expanded", "false");
    }
    await expect(
      dialog.getByTestId("markdown-editor-toolbar").filter({ visible: true }),
    ).toHaveCount(0);
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Resolve", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    await expect(actions.getByRole("button")).toHaveText(["Post Update"]);
    await expectHeroDuration(hero(page), `Lasted ${withUnit(19, "minutes")}`);
    // The strip has gone on with it.
    expect(
      (await stripStates(page)).map((state: StripState): string => {
        return `${state.name}: ${state.standing}`;
      }),
    ).toEqual([
      "Created: reached",
      "Acknowledged: reached",
      "Resolved: current",
    ]);
    await expect
      .poll(async (): Promise<number> => {
        return (await fixture(page)).getItemRequests.length;
      })
      .toBeGreaterThan(incidentReadsBefore);

    const creates: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "IncidentStateTimeline";
      },
    );
    expect(creates).toHaveLength(1);
    expect(JSON.stringify(creates[0]?.data)).toContain(
      RESOLVED_INCIDENT_STATE_ID,
    );
    expect(JSON.stringify(creates[0]?.data)).toContain(INCIDENT_ID);

    // The header AI summary and the feed stayed mounted the whole time.
    expect(await skeletonWasSeen(page)).toBe(false);
    await expect(
      hero(page).getByText(INCIDENT_TLDR, { exact: true }),
    ).toBeVisible();
    await expectNoErrorStates(page);
  });

  test("?state=created: Acknowledge from the alert hero transitions in one click with an Add note toast", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE, "state=created");

    const actions: Locator = page.getByRole("group", { name: "Event actions" });
    await expect(actions.getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      DECLARE_INCIDENT,
      "Add Note",
    ]);
    expect(await stripStates(page)).toEqual([
      { ...ALERT_PAGE.states[0], standing: "current" },
      { name: "Acknowledged", standing: "upcoming" },
      { name: "Resolved", standing: "upcoming" },
    ]);

    await watchForSkeleton(page);
    await actions.getByRole("button", { name: "Acknowledge" }).click();

    // 1-click Acknowledge: no confirmation dialog, toast offers "Add note".
    await expect(
      page.getByRole("dialog", { name: "Acknowledge Alert" }),
    ).toHaveCount(0);
    await expect(page.getByText("Alert acknowledged")).toBeVisible();
    await expect(
      page.getByRole("button", { name: "Add note", exact: true }),
    ).toBeVisible();

    // Declare Incident and Add Note stay after the remaining state action.
    await expect(actions.getByRole("button")).toHaveText([
      "Resolve",
      DECLARE_INCIDENT,
      "Add Note",
    ]);
    await expectRenderedText(heroChips(page), "High");
    await expect(currentState(page)).toHaveText("Acknowledged");
    await expectHeroDuration(
      hero(page),
      `Ongoing for ${withUnit(14, "minutes")}`,
    );
    const creates: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "AlertStateTimeline";
      },
    );
    expect(creates).toHaveLength(1);
    expect(JSON.stringify(creates[0]?.data)).toContain(
      ACKNOWLEDGED_ALERT_STATE_ID,
    );
    expect(await skeletonWasSeen(page)).toBe(false);
  });

  test("?state=created: the alert's folded note opens in the wide dialog and goes with resolving", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE, "state=created");

    const actions: Locator = page.getByRole("group", { name: "Event actions" });
    await actions.getByRole("button", { name: "Resolve" }).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Resolve Alert",
    });
    await expect(dialog).toBeVisible();
    expect((await dialog.boundingBox())!.width).toBeLessThanOrEqual(512);

    const noteFold: Locator = dialog.getByRole("button", {
      name: "Add a private note",
    });
    await noteFold.click();
    await expect(noteFold).toHaveAttribute("aria-expanded", "true");

    // Opened to write, the dialog grows so the toolbar keeps its one line.
    const toolbar: Locator = dialog
      .getByTestId("markdown-editor-toolbar")
      .filter({ visible: true });
    await expect(toolbar).toBeVisible();
    await expect
      .poll(async (): Promise<number> => {
        return (await dialog.boundingBox())!.width;
      })
      .toBeGreaterThan(1000);
    await expect(toolbar.getByTitle("Bold (Ctrl+B)")).toBeVisible();

    await dialog.locator('[contenteditable="true"]').first().click();
    await page.keyboard.type("Paged the payments team.");

    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Resolve", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    const creates: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "AlertStateTimeline";
      },
    );
    expect(creates).toHaveLength(1);
    expect(JSON.stringify(creates[0]?.data)).toContain(RESOLVED_ALERT_STATE_ID);
    expect(String(creates[0]?.miscDataProps?.["privateNote"])).toContain(
      "Paged the payments team.",
    );
    await expectNoErrorStates(page);
  });

  test("?fail=resend keeps the incident page and shows why the resend failed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "fail=resend");

    const details: Locator = card(page, "Incident Details");
    await expect(details).toContainText("Failed");
    await details.getByRole("button", { name: "more details" }).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Notification Status Details",
    });
    await expect(dialog).toContainText(
      "The email provider rejected the batch: 421 too many connections.",
    );
    await dialog.getByRole("button", { name: "Retry" }).click();

    /*
     * Retry asks first: it goes on with those who were not sent it, and
     * says who it reaches now - without the pages already reached.
     */
    const confirm: Locator = page.getByRole("dialog", {
      name: "Retry this notification?",
    });
    await expect(
      confirm.getByTestId("subscriber-notification-resend-description"),
    ).toHaveText(INCIDENT_CREATED_RETRY_DESCRIPTION);
    const retryAudience: Locator = confirm.getByTestId(
      "incident-created-retry-audience",
    );
    await expect(retryAudience).toContainText(
      "Acme EU (up to 1284 email, 3 webhook)",
    );
    await expect(retryAudience).toContainText(
      "Acme US (already sent this notification in full)",
    );
    expect((await fixture(page)).updates).toEqual([]);

    await confirm.getByRole("button", { name: "Retry", exact: true }).click();

    await expect(details.getByRole("alert")).toHaveText(
      "Could not resend notifications: Notifications cannot be resent while the email provider is rate limiting this project.",
    );
    const updates: Array<RecordedWrite> = (await fixture(page)).updates;
    expect(updates).toHaveLength(1);
    expect(updates[0]).toMatchObject({
      modelName: "Incident",
      id: INCIDENT_ID,
    });
    // The page stands as it did.
    await expect(currentState(page)).toHaveText("Resolved");
  });

  test("Retry with every status page ticked resends to all pages, through the server's request", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "fail=resend");

    const details: Locator = card(page, "Incident Details");
    await details.getByRole("button", { name: "more details" }).click();
    await page
      .getByRole("dialog", { name: "Notification Status Details" })
      .getByRole("button", { name: "Retry" })
      .click();

    const confirm: Locator = page.getByRole("dialog", {
      name: "Retry this notification?",
    });
    await confirm
      .getByText(
        "Send it to every status page again, including the pages already reached",
      )
      .click();

    // Every page it reaches now, the ones already reached included.
    await expect(
      confirm.getByTestId("incident-created-resend-audience"),
    ).toContainText("Acme US (up to 1284 email, 3 webhook)");
    await expect(
      confirm.getByTestId("incident-created-retry-audience"),
    ).toHaveCount(0);

    await confirm.getByRole("button", { name: "Resend to all pages" }).click();
    await expect(confirm).toHaveCount(0);

    const resends: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "Incident";
      },
    );
    expect(resends).toHaveLength(1);
    expect(
      resends[0]!.data!["subscriberNotificationStatusOnIncidentCreated"],
    ).toBe("Pending");
    expect(resends[0]!.miscDataProps).toEqual({
      resendIncidentCreatedToAllStatusPages: true,
    });
    // Not the plain Retry.
    expect((await fixture(page)).updates).toEqual([]);
  });

  test("a notification that went out can be resent to every page, after confirming", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const details: Locator = card(page, "Incident Details");
    await expect(details).toContainText("Notifications Sent");
    await details.getByRole("button", { name: "more details" }).click();
    await page
      .getByRole("dialog", { name: "Notification Status Details" })
      .getByRole("button", { name: "Resend" })
      .click();

    const confirm: Locator = page.getByRole("dialog", {
      name: "Send this notification again?",
    });
    await expect(
      confirm.getByTestId("incident-created-resend-audience"),
    ).toContainText("Acme US (up to 1284 email, 3 webhook)");
    await confirm.getByRole("button", { name: "Resend", exact: true }).click();
    await expect(confirm).toHaveCount(0);

    const resends: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "Incident";
      },
    );
    expect(resends).toHaveLength(1);
    expect(resends[0]!.miscDataProps).toEqual({
      resendIncidentCreatedToAllStatusPages: true,
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * Declare an incident from the alert header
 * ---------------------------------------------------------------------------
 */

// The hero actions' Tailwind colours (EventStatusPanel).
const PRIMARY_ACTION_BACKGROUND: string = "rgb(79, 70, 229)"; // indigo-600
// What does not move the record: no fill of its own, and gray words.
const QUIET_BACKGROUND: string = "rgba(0, 0, 0, 0)";
const QUIET_ACTION_TEXT: string = "rgb(75, 85, 99)"; // gray-600
// focus-visible:ring-indigo-500, drawn as a box-shadow.
const FOCUS_RING: RegExp = /rgb\(99, 102, 241\) 0px 0px 0px 4px/;

interface AlertHeroState {
  // Test title and screenshot name.
  name: string;
  // The fixture's ?state= for alert #311 ("" is the default, resolved).
  query: string;
  // The state buttons, in order, before Declare Incident.
  stateActions: ReadonlyArray<string>;
  // The one indigo (primary) state action, when there is one.
  primaryAction?: string | undefined;
}

const CREATED_ALERT: AlertHeroState = {
  name: "created",
  query: "state=created",
  stateActions: ["Acknowledge", "Resolve"],
  primaryAction: "Acknowledge",
};

const ACKNOWLEDGED_ALERT: AlertHeroState = {
  name: "acknowledged",
  query: "state=ongoing",
  stateActions: ["Resolve"],
  primaryAction: "Resolve",
};

const RESOLVED_ALERT: AlertHeroState = {
  name: "resolved",
  query: "",
  stateActions: [],
};

const ALERT_HERO_STATES: ReadonlyArray<AlertHeroState> = [
  CREATED_ALERT,
  ACKNOWLEDGED_ALERT,
  RESOLVED_ALERT,
];

// Phone, tablet beside the side menu, small laptop, laptop, desktop.
const HERO_WIDTHS: ReadonlyArray<number> = [390, 768, 1024, 1280, 1440];

function declareIncidentButton(page: Page): Locator {
  return heroActions(page).locator(`#${DECLARE_INCIDENT_BUTTON_ID}`);
}

function declareIncidentWrapper(page: Page): Locator {
  return heroActions(page).getByTestId(
    `${DECLARE_INCIDENT_BUTTON_ID}-disabled-wrapper`,
  );
}

function heroActionButton(page: Page, label: string): Locator {
  return heroActions(page).getByRole("button", { name: label, exact: true });
}

interface ActionPosition {
  label: string;
  top: number;
  left: number;
}

// The hero's buttons, grouped into the rows they wrap onto, top to bottom.
async function heroActionRows(page: Page): Promise<Array<Array<string>>> {
  const positions: Array<ActionPosition> = await heroActions(page)
    .getByRole("button")
    .evaluateAll((buttons: Array<Element>): Array<ActionPosition> => {
      return buttons.map((button: Element): ActionPosition => {
        const rect: DOMRect = button.getBoundingClientRect();
        return {
          label: (button.textContent || "").trim(),
          top: rect.top,
          left: rect.left,
        };
      });
    });
  const rows: Array<Array<ActionPosition>> = [];
  for (const position of [...positions].sort(
    (a: ActionPosition, b: ActionPosition): number => {
      return a.top - b.top || a.left - b.left;
    },
  )) {
    const row: Array<ActionPosition> | undefined = rows.find(
      (candidate: Array<ActionPosition>): boolean => {
        return Math.abs(candidate[0]!.top - position.top) <= 2;
      },
    );
    if (row) {
      row.push(position);
    } else {
      rows.push([position]);
    }
  }
  return rows.map((row: Array<ActionPosition>): Array<string> => {
    return row.map((position: ActionPosition): string => {
      return position.label;
    });
  });
}

/*
 * Records whether a dialog is ever mounted, so a test can prove an action
 * went straight to its page without opening the state-change modal on the
 * way. Client-side navigation keeps the window, so this survives it.
 */
async function watchForDialog(page: Page): Promise<void> {
  await page.evaluate((): void => {
    const target: { __dialogSeen?: boolean } = window as unknown as {
      __dialogSeen?: boolean;
    };
    target.__dialogSeen = Boolean(document.querySelector("[role='dialog']"));
    new MutationObserver((): void => {
      if (document.querySelector("[role='dialog']")) {
        target.__dialogSeen = true;
      }
    }).observe(document.body, { childList: true, subtree: true });
  });
}

async function dialogWasSeen(page: Page): Promise<boolean> {
  return page.evaluate((): boolean => {
    return Boolean(
      (window as unknown as { __dialogSeen?: boolean }).__dialogSeen,
    );
  });
}

// The create-incident page for alert #311, and nothing written on the way.
async function expectDeclaringFromAlert(page: Page): Promise<void> {
  await expect(page.getByTestId("stub-page")).toHaveAttribute(
    "data-page",
    "INCIDENT_CREATE",
  );
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(
    "Create Incident",
  );
  expect(page.url()).toBe(
    `http://127.0.0.1:${PORT}${DECLARE_INCIDENT_FROM_ALERT_PATH}`,
  );
  const url: URL = new URL(page.url());
  expect(url.pathname).toBe(`${DASHBOARD}/incidents/create`);
  // Only this alert, and none of the alert page's own ?state= scenario.
  expect(url.search).toBe(`?alertIds=${ALERT_ID}`);
  expect(url.searchParams.getAll("alertIds")).toEqual([ALERT_ID]);

  expect(await dialogWasSeen(page), "a dialog opened on the way").toBe(false);
  const state: FixtureState = await fixture(page);
  expect(state.creates, "records created").toEqual([]);
  expect(state.updates, "records updated").toEqual([]);
  expect(state.deletes, "records deleted").toEqual([]);
}

test.describe("declare an incident from the alert hero", () => {
  for (const alertState of ALERT_HERO_STATES) {
    test(`${alertState.name} alert: Declare Incident follows the state actions, quieter than they are, and opens the create page`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, ALERT_PAGE, alertState.query);

      const actions: Locator = heroActions(page);
      await expect(actions.getByRole("button")).toHaveText([
        ...alertState.stateActions,
        DECLARE_INCIDENT,
        "Add Note",
      ]);
      // Declaring is not a state, so it never adds a menu of states.
      await expect(
        actions.getByRole("button", { name: "Change State" }),
      ).toHaveCount(0);

      const declare: Locator = declareIncidentButton(page);
      await expect(declare).toBeVisible();
      await expect(declare).toBeEnabled();
      await expect(declare).toHaveAttribute("type", "button");
      await expect(declare).toHaveAttribute("title", DECLARE_INCIDENT);
      await expect(declare).toHaveAccessibleName(DECLARE_INCIDENT);
      await expect(declare.locator("svg")).toHaveCount(1);
      // Allowed: a plain button, with no disabled-reason wrapper around it.
      await expect(declareIncidentWrapper(page)).toHaveCount(0);

      /*
       * Only what moves the alert is a button (#22021): what else a reader
       * can do is words after an icon, with no fill and no border, as tall
       * to press as the buttons before it.
       */
      for (const quiet of [declare, heroActionButton(page, "Add Note")]) {
        await expect(quiet).toHaveCSS("background-color", QUIET_BACKGROUND);
        await expect(quiet).toHaveCSS("border-top-width", "0px");
        await expect(quiet).toHaveCSS("color", QUIET_ACTION_TEXT);
        await expect(quiet).toHaveCSS("height", "36px");
      }
      for (const label of alertState.stateActions) {
        await expect(heroActionButton(page, label)).toHaveCSS(
          "border-top-width",
          "1px",
        );
      }

      // The state action stays the only primary (indigo) button.
      const backgrounds: Array<string> = await actions
        .getByRole("button")
        .evaluateAll((buttons: Array<Element>): Array<string> => {
          return buttons.map((button: Element): string => {
            return window.getComputedStyle(button).backgroundColor;
          });
        });
      expect(
        backgrounds.filter((color: string): boolean => {
          return color === PRIMARY_ACTION_BACKGROUND;
        }),
      ).toHaveLength(alertState.primaryAction ? 1 : 0);
      if (alertState.primaryAction) {
        await expect(
          heroActionButton(page, alertState.primaryAction),
        ).toHaveCSS("background-color", PRIMARY_ACTION_BACKGROUND);
      }

      // Last in the row, on the same line as the state actions.
      const declareBox: Box = await documentBox(declare);
      for (const label of alertState.stateActions) {
        const box: Box = await documentBox(heroActionButton(page, label));
        expect(
          Math.abs(box.y - declareBox.y),
          `${label} shares the row`,
        ).toBeLessThanOrEqual(1);
        expect(declareBox.x, `after ${label}`).toBeGreaterThanOrEqual(
          box.x + box.width,
        );
        await expect(heroActionButton(page, label)).toHaveCSS("height", "36px");
      }

      // Offering the action is a permission check: nothing is fetched for it.
      const readModels: Array<string> = (await fixture(page)).listRequests.map(
        (request: RecordedModelRequest): string => {
          return request.modelName;
        },
      );
      expect(readModels).not.toContain("IncidentAlert");

      await watchForDialog(page);
      await declare.click();
      await expectDeclaringFromAlert(page);
    });
  }

  test("the create page is a new history entry: Back returns to the alert", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE, CREATED_ALERT.query);
    await watchForDialog(page);
    await declareIncidentButton(page).click();
    await expectDeclaringFromAlert(page);

    await page.goBack();
    expect(new URL(page.url()).pathname).toBe(ALERT_PATH);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      ALERT_PAGE.pageTitle,
    );
    await expect(heroActions(page).getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      DECLARE_INCIDENT,
      "Add Note",
    ]);
  });

  test("keyboard: Tab reaches Declare Incident after Resolve and Enter opens the create page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE, CREATED_ALERT.query);
    const acknowledge: Locator = heroActionButton(page, "Acknowledge");
    const resolve: Locator = heroActionButton(page, "Resolve");
    const declare: Locator = declareIncidentButton(page);

    await acknowledge.focus();
    await page.keyboard.press("Tab");
    await expect(resolve).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(declare).toBeFocused();
    // Keyboard focus draws the indigo ring.
    await expect(declare).toHaveCSS("box-shadow", FOCUS_RING);

    await page.keyboard.press("Shift+Tab");
    await expect(resolve).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(declare).toBeFocused();

    await watchForDialog(page);
    await page.keyboard.press("Enter");
    await expectDeclaringFromAlert(page);
  });

  test("keyboard: Space on Declare Incident opens the create page from a resolved alert", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE);
    const declare: Locator = declareIncidentButton(page);
    await declare.focus();
    await expect(declare).toBeFocused();
    await watchForDialog(page);
    await page.keyboard.press("Space");
    await expectDeclaringFromAlert(page);
  });

  test("?role=alert-member: Declare Incident is disabled and says which permission is missing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      ALERT_PAGE,
      `${CREATED_ALERT.query}&role=alert-member`,
    );

    // An alert member may still acknowledge, resolve, and add a note.
    const actions: Locator = heroActions(page);
    await expect(actions.getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      DECLARE_INCIDENT,
      "Add Note",
    ]);
    await expect(heroActionButton(page, "Acknowledge")).toBeEnabled();
    await expect(heroActionButton(page, "Resolve")).toBeEnabled();

    const declare: Locator = declareIncidentButton(page);
    const wrapper: Locator = declareIncidentWrapper(page);
    await expect(declare).toBeDisabled();
    await expect(declare).toHaveAttribute("aria-disabled", "true");
    expect(await declare.getAttribute("title")).toBeNull();
    await expect(declare).toHaveCSS("opacity", "0.5");
    await expect(declare).toHaveCSS("background-color", QUIET_BACKGROUND);
    await expect(wrapper).toHaveAttribute("tabindex", "0");
    await expect(wrapper.locator(`#${DECLARE_INCIDENT_BUTTON_ID}`)).toHaveCount(
      1,
    );

    // Pointing at it says why, and the wrapper is described by that reason.
    await wrapper.hover();
    const tooltip: Locator = page.getByRole("tooltip");
    await expect(tooltip).toBeVisible();
    await expect(tooltip).toHaveText(DECLARE_INCIDENT_DENIED);
    await expect(wrapper).toHaveAccessibleDescription(DECLARE_INCIDENT_DENIED);

    // Clicking it goes nowhere and writes nothing.
    await watchForDialog(page);
    await wrapper.click();
    await expect(page.getByTestId("stub-page")).toHaveCount(0);
    expect(new URL(page.url()).pathname).toBe(ALERT_PATH);

    // The keyboard reaches it too and hears why; Enter or Space does nothing.
    await page.mouse.move(0, 0);
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await heroActionButton(page, "Resolve").focus();
    await page.keyboard.press("Tab");
    await expect(wrapper).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveText(DECLARE_INCIDENT_DENIED);
    await page.keyboard.press("Enter");
    await page.keyboard.press("Space");
    await expect(page.getByTestId("stub-page")).toHaveCount(0);
    expect(new URL(page.url()).pathname).toBe(ALERT_PATH);
    expect(await dialogWasSeen(page), "a dialog opened").toBe(false);
    const state: FixtureState = await fixture(page);
    expect(state.creates).toEqual([]);
    expect(state.updates).toEqual([]);
  });

  test("?role=loading: the header offers no action until the permission snapshot arrives", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Without permissions the details card has nothing it may show.
    await openReady(page, ALERT_PAGE, `${CREATED_ALERT.query}&role=loading`, [
      REPORT_CAVEAT,
    ]);
    /*
     * Who may acknowledge, resolve or declare is not known yet: the header
     * offers none of them rather than accuse the reader of lacking a
     * permission they may hold, and still says what the alert is.
     */
    await expect(heroActions(page)).toHaveCount(0);
    await expect(page.locator(`#${DECLARE_INCIDENT_BUTTON_ID}`)).toHaveCount(0);
    await expect(declareIncidentWrapper(page)).toHaveCount(0);
    await expect(
      hero(page).getByTestId("event-header-split-button"),
    ).toHaveCount(0);
    await expectRenderedText(heroChips(page), "High");
    await expect(currentState(page)).toHaveText("Created");
    await expect(hero(page)).toHaveAttribute(
      "data-actions-beside-from",
      "never",
    );
  });

  // Resolved and ongoing incidents are covered in "incident and alert overview".
  test("a created incident's hero keeps its state actions and Post Update", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=created");
    await expect(heroActions(page).getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      "Post Update",
    ]);
    await expect(page.locator(`#${DECLARE_INCIDENT_BUTTON_ID}`)).toHaveCount(0);
  });
});

/*
 * ---------------------------------------------------------------------------
 * The header, by its own width
 * ---------------------------------------------------------------------------
 * The header sits beside the record's side menu, so it lays itself out by
 * its own width (container queries), never the window's: how severe the
 * record is and for how long, with the actions beside that from the width
 * they need, or on rows of their own under it below that; then the strip of
 * states, side by side where the longest word of each fits, or a list; then
 * the facts. The header works the widths out from its words in the reader's
 * language, and says the first of them (data-actions-beside-from). The
 * record's name is the page's own heading over it, whole at every width.
 *
 * Production ships Inter (views/index.ejs), and the header's widths are
 * worked out for it; the fixture serves it the way production declares it,
 * and these tests measure once it has loaded.
 */

// gap-y-2: between the pills and the actions' own rows.
const TOP_ROW_GAP_Y: number = 8;
// gap-x-4: between the pills and the actions beside them.
const TOP_ROW_GAP_X: number = 16;
// A button's height, and so the line of pills beside the buttons (min-h-9).
const ACTION_HEIGHT: number = 36;
// A state button of more than one line of words: its lines, its padding, its border.
const ACTION_LINE_HEIGHT: number = 20;
const ACTION_LINES_PADDING: number = 10;
const PX_PER_REM: number = 16;

/*
 * The page is drawn in production's Inter, which the fixture serves as
 * views/index.ejs declares it (Fixture/server.js): measure once it has
 * loaded, not in the fallback a swap shows first.
 */
async function waitForProductionFont(page: Page): Promise<void> {
  expect(
    await page.evaluate(async (): Promise<number> => {
      return (await document.fonts.load("600 14px Inter")).length;
    }),
    "Inter loaded",
  ).toBeGreaterThan(0);
}

function heroTopRow(page: Page): Locator {
  return hero(page).getByTestId("event-header-top");
}

// The actions' group in any language: its name is the reader's ("Ereignisaktionen").
function heroActionsGroup(page: Page): Locator {
  return hero(page).getByTestId("event-header-actions");
}

// The page's own heading: the record's number and its name, said there alone.
function recordHeading(page: Page): Locator {
  return page.getByRole("heading", { level: 1 });
}

interface HeroTopRowBoxes {
  // The pills with how long, and the actions, inside the padding.
  row: Box;
  chips: Box;
  actions: Box;
}

async function heroTopRowBoxes(page: Page): Promise<HeroTopRowBoxes> {
  const [row, chips, actions] = (await documentBoxes(page, [
    heroTopRow(page),
    heroChips(page),
    heroActionsGroup(page),
  ])) as [Box, Box, Box];
  return { row, chips, actions };
}

// The width the header's container queries read: the card's, inside its border.
async function heroQueryWidth(page: Page): Promise<number> {
  return hero(page).evaluate((element: Element): number => {
    return (element as HTMLElement).clientWidth;
  });
}

// From what width the header says its actions sit beside the pills, in px.
async function heroBesideFromPx(page: Page): Promise<number | null> {
  const value: string | null = await hero(page).getAttribute(
    "data-actions-beside-from",
  );
  expect(value, "the header says where its actions go").toMatch(
    /^(never|\d+rem)$/,
  );
  return value === "never"
    ? null
    : Number((value || "").replace("rem", "")) * PX_PER_REM;
}

async function isHeroBeside(page: Page): Promise<boolean> {
  const from: number | null = await heroBesideFromPx(page);
  return from !== null && (await heroQueryWidth(page)) >= from;
}

/*
 * Narrower than its actions need: the pills, then the actions one gap under
 * them, on rows as wide as the header.
 */
function expectActionsUnderPills(boxes: HeroTopRowBoxes, at: string): void {
  expect(
    Math.abs(boxes.chips.y - boxes.row.y),
    `${at}: the pills lead the header`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(
      boxes.actions.y - (boxes.chips.y + boxes.chips.height) - TOP_ROW_GAP_Y,
    ),
    `${at}: the actions start one gap under the pills`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(boxes.actions.x - boxes.row.x),
    `${at}: the actions' row starts where the header does`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(boxes.actions.width - boxes.row.width),
    `${at}: the actions' row spans the header`,
  ).toBeLessThanOrEqual(1);
}

/*
 * As wide as its actions need, or wider: the pills at the start of the
 * first line and the actions on one row at its end, level with them.
 */
function expectActionsBesidePills(boxes: HeroTopRowBoxes, at: string): void {
  expect(
    Math.abs(boxes.chips.x - boxes.row.x),
    `${at}: the pills start where the header does`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(boxes.actions.y - boxes.row.y) +
      Math.abs(boxes.chips.y - boxes.row.y),
    `${at}: the actions are level with the pills`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(
      boxes.actions.x + boxes.actions.width - (boxes.row.x + boxes.row.width),
    ),
    `${at}: the actions end where the header does`,
  ).toBeLessThanOrEqual(1);
  expect(
    boxes.actions.x - (boxes.chips.x + boxes.chips.width),
    `${at}: the gap between the pills and the actions`,
  ).toBeGreaterThanOrEqual(TOP_ROW_GAP_X - 1);
  // Neither wraps: the pills keep one line and the buttons one row.
  expect(
    Math.abs(boxes.chips.height - ACTION_HEIGHT),
    `${at}: the pills keep one line, as tall as the buttons`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(boxes.actions.height - ACTION_HEIGHT),
    `${at}: the buttons keep one row`,
  ).toBeLessThanOrEqual(1);
}

/*
 * The record's name is whole in the page's heading, in as many lines as it
 * needs: nothing under it says the name again, so nothing of it may be
 * hidden behind an ellipsis.
 */
async function expectRecordNameWhole(page: Page, at: string): Promise<void> {
  expect(
    await isOverflowing(recordHeading(page)),
    `${at}: the record's name is cut`,
  ).toBe(false);
  await expect(
    hero(page).getByRole("heading", { level: 1 }),
    `${at}: the header names the record again`,
  ).toHaveCount(0);
}

interface HeroButtonLook {
  label: string;
  box: Box;
  isCut: boolean;
  /*
   * A long state name goes on to a second line, and on a phone to a third.
   * None for the chevron of the other states, which has no words.
   */
  lineCount: number;
}

async function heroHeaderAndButtons(page: Page): Promise<{
  header: Box;
  looks: Array<HeroButtonLook>;
}> {
  const heroHandle: ElementHandle<Element> = (await hero(
    page,
  ).elementHandle()) as ElementHandle<Element>;
  const buttonHandles: Array<ElementHandle<Element>> = [];

  try {
    for (const button of await heroActionsGroup(page)
      .getByRole("button")
      .all()) {
      buttonHandles.push(
        (await button.elementHandle()) as ElementHandle<Element>,
      );
    }

    return await page.evaluate(
      ([headerElement, buttons]: [Element, Array<Element>]): {
        header: Box;
        looks: Array<HeroButtonLook>;
      } => {
        const headerRect: DOMRect = headerElement.getBoundingClientRect();
        return {
          header: {
            x: headerRect.left + window.scrollX,
            y: headerRect.top + window.scrollY,
            width: headerRect.width,
            height: headerRect.height,
          },
          looks: buttons.map((button: Element): HeroButtonLook => {
            const rect: DOMRect = button.getBoundingClientRect();
            const label: Element | null = button.querySelector(
              "span.truncate, span.line-clamp-3",
            );
            const lineHeight: number = label
              ? parseFloat(window.getComputedStyle(label).lineHeight)
              : 0;
            return {
              label:
                (button.textContent || "").trim() ||
                button.getAttribute("aria-label") ||
                "",
              box: {
                x: rect.left + window.scrollX,
                y: rect.top + window.scrollY,
                width: rect.width,
                height: rect.height,
              },
              isCut: label
                ? label.scrollWidth > label.clientWidth + 1 ||
                  label.scrollHeight > label.clientHeight + 2
                : false,
              lineCount: label
                ? Math.round(label.clientHeight / lineHeight)
                : 0,
            };
          }),
        };
      },
      [heroHandle, buttonHandles] as [
        ElementHandle<Element>,
        Array<ElementHandle<Element>>,
      ],
    );
  } finally {
    await Promise.all([
      heroHandle.dispose(),
      ...buttonHandles.map((handle: ElementHandle<Element>): Promise<void> => {
        return handle.dispose();
      }),
    ]);
  }
}

/*
 * Every button the header offers - the chevron of the other states too -
 * inside the card, its words whole, and as tall as its words: 36px on one
 * line, and only a long state name goes on to more.
 */
async function expectHeroButtonsWhole(page: Page, at: string): Promise<void> {
  const { header, looks } = await heroHeaderAndButtons(page);

  expect(looks.length, `${at}: buttons`).toBeGreaterThan(0);
  for (const look of looks) {
    expect({ at, button: look.label, cut: look.isCut }).toEqual({
      at,
      button: look.label,
      cut: false,
    });
    // The chevron is as tall as the button it is joined to.
    if (look.lineCount > 0) {
      expect(
        look.box.height,
        `${at}: ${look.label} is as tall as its ${look.lineCount} lines`,
      ).toBeCloseTo(
        Math.max(
          ACTION_HEIGHT,
          look.lineCount * ACTION_LINE_HEIGHT + ACTION_LINES_PADDING,
        ),
        0,
      );
    }
    expect(
      look.box.x,
      `${at}: ${look.label} starts inside the header`,
    ).toBeGreaterThanOrEqual(header.x);
    expect(
      look.box.x + look.box.width,
      `${at}: ${look.label} ends inside the header`,
    ).toBeLessThanOrEqual(header.x + header.width);
    expect(
      look.box.y + look.box.height,
      `${at}: ${look.label} ends inside the header`,
    ).toBeLessThanOrEqual(header.y + header.height);
  }

  await expectSplitButtonJoined(page, at);
}

/*
 * The main button and the chevron of the other states are one control: they
 * touch, on one line and at one height, the chevron after the button - on
 * its other side where the page reads right to left.
 */
async function expectSplitButtonJoined(page: Page, at: string): Promise<void> {
  const split: Locator = hero(page).getByTestId("event-header-split-button");

  if ((await split.count()) === 0) {
    return;
  }

  const buttons: Locator = split.getByRole("button");
  await expect(buttons).toHaveCount(2);
  const [main, chevron] = (await documentBoxes(page, [
    buttons.nth(0),
    buttons.nth(1),
  ])) as [Box, Box];
  const isRightToLeft: boolean = await split.evaluate(
    (element: Element): boolean => {
      return window.getComputedStyle(element).direction === "rtl";
    },
  );
  const [before, after]: [Box, Box] = isRightToLeft
    ? [chevron, main]
    : [main, chevron];

  expect(
    Math.abs(chevron.y - main.y),
    `${at}: the chevron is level with its button`,
  ).toBeLessThanOrEqual(0.5);
  expect(
    Math.abs(chevron.height - main.height),
    `${at}: the chevron is as tall as its button`,
  ).toBeLessThanOrEqual(0.5);
  expect(
    Math.abs(after.x - (before.x + before.width)),
    `${at}: the chevron touches its button`,
  ).toBeLessThanOrEqual(1.5);
}

interface StripLook {
  // The states stand side by side; otherwise each is under the one before.
  isAcross: boolean;
  // The top row says the state in a pill too.
  hasPill: boolean;
  // Names that lose a letter, or are broken inside a word.
  broken: Array<string>;
  // Steps that run into the next one, or out of the header.
  misplaced: Array<string>;
  // How far apart the dots are from one line: 0 where they are on one.
  dotsOff: number;
}

/*
 * The strip of states: side by side, or a list where the header has no room
 * for the longest word of each - never in between. Every name is whole, none
 * is broken inside a word, the dots are on one line, and the state is said
 * once: in the top row too only where the strip is a list under the buttons.
 */
async function expectStripTidy(page: Page, at: string): Promise<void> {
  const strip: Locator = stateStrip(page);

  if ((await strip.count()) === 0) {
    return;
  }

  const look: StripLook = await strip.evaluate((list: Element): StripLook => {
    const header: Element = list.closest("[data-testid='event-header']")!;
    const edge: DOMRect = header.getBoundingClientRect();
    const steps: Array<Element> = Array.from(list.children);
    const boxes: Array<DOMRect> = steps.map((step: Element): DOMRect => {
      return step.getBoundingClientRect();
    });
    const isAcross: boolean =
      boxes.length > 1 && Math.abs(boxes[0]!.top - boxes[1]!.top) <= 1;
    const isRightToLeft: boolean = getComputedStyle(list).direction === "rtl";
    const broken: Array<string> = [];
    const misplaced: Array<string> = [];

    steps.forEach((step: Element, index: number): void => {
      const name: HTMLElement = step.querySelector(
        "[data-testid='event-state-track-name']",
      )!;
      const text: string = (name.textContent || "").trim();
      if (name.scrollWidth > name.clientWidth + 1) {
        broken.push(`${text}: cut`);
      }
      // Each word on one line: a word that is not has two boxes or more.
      const walker: TreeWalker = document.createTreeWalker(
        name,
        NodeFilter.SHOW_TEXT,
      );
      let node: Node | null = walker.nextNode();
      while (node) {
        const words: string = node.textContent || "";
        for (const word of words.matchAll(/[^\s\u00ad-]+/gu)) {
          const range: Range = document.createRange();
          range.setStart(node, word.index!);
          range.setEnd(node, word.index! + word[0].length);
          const tops: Set<number> = new Set(
            Array.from(range.getClientRects()).map((rect: DOMRect): number => {
              return Math.round(rect.top);
            }),
          );
          if (tops.size > 1) {
            broken.push(`${text}: broken inside "${word[0]}"`);
          }
        }
        node = walker.nextNode();
      }

      const box: DOMRect = boxes[index]!;
      const next: DOMRect | undefined = boxes[index + 1];
      if (box.left < edge.left - 0.5 || box.right > edge.right + 0.5) {
        misplaced.push(`${text}: out of the header`);
      }
      if (next) {
        const isAfter: boolean = !isAcross
          ? next.top >= box.bottom - 0.5 && Math.abs(next.left - box.left) <= 1
          : isRightToLeft
            ? next.right <= box.left + 0.5
            : next.left >= box.right - 0.5;
        if (!isAfter) {
          misplaced.push(`${text}: runs into the next`);
        }
      }
    });

    const dots: Array<number> = steps.map((step: Element): number => {
      const dot: DOMRect = step
        .querySelector("[data-testid='event-state-track-dot']")!
        .getBoundingClientRect();
      return isAcross ? dot.top + dot.height / 2 : dot.left + dot.width / 2;
    });
    const pill: HTMLElement | null = header.querySelector(
      "[data-testid='event-header-state']",
    );

    return {
      isAcross,
      hasPill: Boolean(pill && pill.getClientRects().length > 0),
      broken,
      misplaced,
      dotsOff: Math.max(...dots) - Math.min(...dots),
    };
  });

  expect({ at, broken: look.broken }).toEqual({ at, broken: [] });
  expect({ at, misplaced: look.misplaced }).toEqual({ at, misplaced: [] });
  expect(look.dotsOff, `${at}: the dots are on one line`).toBeLessThanOrEqual(
    0.5,
  );
  expect({ at, pill: look.hasPill }).toEqual({ at, pill: !look.isAcross });
}

interface NoticeControlLook {
  label: string;
  left: number;
  right: number;
  top: number;
  bottom: number;
  isCut: boolean;
}

/*
 * The band at the foot of the header: its buttons and links - View full
 * report, Show more - inside the card, their words whole, and never run
 * into each other. In German on a phone "Mehr anzeigen" and "Vollständigen
 * Bericht anzeigen" once shared a line too narrow for both and overlapped.
 */
async function expectNoticeTidy(page: Page, at: string): Promise<void> {
  const band: Locator = hero(page).getByTestId("event-header-notice");

  if ((await band.count()) === 0) {
    return;
  }

  const { bandBox, controls } = await band.evaluate(
    (
      bandElement: Element,
    ): { bandBox: Box; controls: Array<NoticeControlLook> } => {
      const bandRect: DOMRect = bandElement.getBoundingClientRect();
      return {
        bandBox: {
          x: bandRect.left + window.scrollX,
          y: bandRect.top + window.scrollY,
          width: bandRect.width,
          height: bandRect.height,
        },
        controls: Array.from(bandElement.querySelectorAll("button, a")).map(
          (element: Element): NoticeControlLook => {
            const rect: DOMRect = element.getBoundingClientRect();
            return {
              label: (element.textContent || "").trim(),
              left: rect.left + window.scrollX,
              right: rect.right + window.scrollX,
              top: rect.top + window.scrollY,
              bottom: rect.bottom + window.scrollY,
              isCut: element.scrollWidth > element.clientWidth + 1,
            };
          },
        ),
      };
    },
  );

  for (const control of controls) {
    expect({ at, control: control.label, cut: control.isCut }).toEqual({
      at,
      control: control.label,
      cut: false,
    });
    expect(
      control.left,
      `${at}: ${control.label} starts in the band`,
    ).toBeGreaterThanOrEqual(bandBox.x - 1);
    expect(
      control.right,
      `${at}: ${control.label} ends in the band`,
    ).toBeLessThanOrEqual(bandBox.x + bandBox.width + 1);
  }

  for (let first: number = 0; first < controls.length; first++) {
    for (let second: number = first + 1; second < controls.length; second++) {
      const a: NoticeControlLook = controls[first]!;
      const b: NoticeControlLook = controls[second]!;
      const overlapX: number =
        Math.min(a.right, b.right) - Math.max(a.left, b.left);
      const overlapY: number =
        Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
      expect(
        overlapX > 1 && overlapY > 1,
        `${at}: "${a.label}" and "${b.label}" overlap`,
      ).toBe(false);
    }
  }
}

// EventHeaderLayout's EVENT_HEADER_FACT_COLUMN_STEPS.
const FACT_COLUMN_STEPS: ReadonlyArray<{ columns: number; widthRem: number }> =
  [
    { columns: 2, widthRem: 18 },
    { columns: 3, widthRem: 34 },
    { columns: 4, widthRem: 50 },
    { columns: 5, widthRem: 64 },
  ];

interface HeroFactsLook {
  columns: number;
  count: number;
  cut: Array<string>;
}

/*
 * The facts on a grid that follows the header's width - one column in the
 * narrowest place, up to five on a wide screen - in as few rows as that
 * allows, shared out evenly (four facts where three fit are two rows of
 * two, never three and one left alone), every label and value whole.
 */
async function expectFactsOnTheirGrid(page: Page, at: string): Promise<void> {
  const width: number = await heroQueryWidth(page);
  const look: HeroFactsLook = await hero(page)
    .getByTestId("event-status-facts")
    .evaluate((facts: Element): HeroFactsLook => {
      return {
        columns: window
          .getComputedStyle(facts)
          .gridTemplateColumns.split(" ")
          .filter((column: string): boolean => {
            return column.length > 0;
          }).length,
        count: facts.children.length,
        cut: Array.from(facts.querySelectorAll("dt, dd"))
          .filter((element: Element): boolean => {
            return element.scrollWidth > element.clientWidth + 1;
          })
          .map((element: Element): string => {
            return (element.textContent || "").trim();
          }),
      };
    });
  const allowed: number = FACT_COLUMN_STEPS.reduce(
    (most: number, step: { columns: number; widthRem: number }): number => {
      return width >= step.widthRem * PX_PER_REM ? step.columns : most;
    },
    1,
  );
  const rows: number = Math.ceil(look.count / Math.min(look.count, allowed));
  const columns: number = Math.ceil(look.count / rows);

  expect({ at, columns: look.columns }).toEqual({ at, columns });
  // No row is left with a lone fact under a fuller one, where that can be helped.
  if (look.count > columns) {
    expect(
      look.count % columns === 0 || look.count % columns >= columns - 1,
      `${at}: ${look.count} facts in ${columns} columns`,
    ).toBe(true);
  }
  expect({ at, cut: look.cut }).toEqual({ at, cut: [] });
}

/*
 * The header at the width it has: its actions beside the pills from the
 * width it says they need and under them below it, every button whole and
 * inside the card, the chevron joined to its button, the strip of states
 * whole, the facts on their grid, and nothing wider than the page.
 */
async function expectHeaderAtItsWidth(page: Page, at: string): Promise<void> {
  if ((await heroActionsGroup(page).count()) > 0) {
    const boxes: HeroTopRowBoxes = await heroTopRowBoxes(page);
    if (await isHeroBeside(page)) {
      expectActionsBesidePills(boxes, at);
    } else {
      expectActionsUnderPills(boxes, at);
    }
    await expectHeroButtonsWhole(page, at);
  }
  await expectRecordNameWhole(page, at);
  await expectStripTidy(page, at);
  await expectFactsOnTheirGrid(page, at);
  await expectNoticeTidy(page, at);
  await expectNoSidewaysScroll(page, { tolerance: 1 });
}

// The buttons of a header that move the record, as the cases here name them.
const STATE_ACTIONS: ReadonlyArray<string> = ["Acknowledge", "Resolve"];

interface HeroLayoutCase {
  // Test title.
  title: string;
  // Screenshot name, before the width.
  screenshot: string;
  eventPage: EventPage;
  query: string;
  // The header's buttons, in order.
  labels: ReadonlyArray<string>;
  // From what width it says they sit beside the pills.
  besideFrom: string;
  // The rows they wrap onto at each of HERO_WIDTHS, top to bottom.
  rows: Readonly<Record<number, ReadonlyArray<ReadonlyArray<string>>>>;
  // The widths, of HERO_WIDTHS, at which they sit beside the pills.
  besideAt: ReadonlyArray<number>;
}

const ALL_CREATED_ALERT_ACTIONS: ReadonlyArray<string> = [
  ...CREATED_ALERT.stateActions,
  DECLARE_INCIDENT,
  "Add Note",
];

// ?title=long: Alert #311 with a title longer than a laptop's header is wide.
const ALERT_LONG_TITLE: string =
  "Payment webhook 5xx rate above 5% on the eu-west-1 checkout cluster";
const LONG_TITLE_ALERT_PAGE: EventPage = {
  ...ALERT_PAGE,
  pageTitle: `#311 ${ALERT_LONG_TITLE}`,
  title: ALERT_LONG_TITLE,
};

/*
 * The header is 324px wide inside its border on a 390px phone, 414px beside
 * the side menu at 768px, 618px at 1024px, 874px at 1280px and 1034px at
 * 1440px. A created alert's four actions, and a created alert episode's,
 * need 60rem (960px) beside its severity and how long, so they have a row of
 * their own up to a laptop; a resolved alert's two and a created incident's
 * three go beside them as soon as the header is as wide as they say. On a
 * phone's header - the tablet's beside the side menu is one - what moves the
 * record keeps its own rows, and what does not is one row under them.
 */
const HERO_LAYOUT_CASES: ReadonlyArray<HeroLayoutCase> = [
  {
    title: "created alert",
    screenshot: "alert-hero-created",
    eventPage: ALERT_PAGE,
    query: CREATED_ALERT.query,
    labels: ALL_CREATED_ALERT_ACTIONS,
    besideFrom: "60rem",
    rows: {
      390: [
        ["Acknowledge", "Resolve"],
        [DECLARE_INCIDENT, "Add Note"],
      ],
      768: [
        ["Acknowledge", "Resolve"],
        [DECLARE_INCIDENT, "Add Note"],
      ],
      1024: [ALL_CREATED_ALERT_ACTIONS],
      1280: [ALL_CREATED_ALERT_ACTIONS],
      1440: [ALL_CREATED_ALERT_ACTIONS],
    },
    besideAt: [1440],
  },
  {
    /*
     * An alert episode's header offers what an alert's does since #13428 -
     * Declare Incident escalates every alert in it into one incident - and
     * its four actions are laid out as an alert's four are.
     */
    title: "created alert episode",
    screenshot: "alert-episode-hero-created",
    eventPage: ALERT_EPISODE_PAGE,
    query: "state=created",
    labels: ALL_CREATED_ALERT_ACTIONS,
    besideFrom: "60rem",
    rows: {
      390: [
        ["Acknowledge", "Resolve"],
        [DECLARE_INCIDENT, "Add Note"],
      ],
      768: [
        ["Acknowledge", "Resolve"],
        [DECLARE_INCIDENT, "Add Note"],
      ],
      1024: [ALL_CREATED_ALERT_ACTIONS],
      1280: [ALL_CREATED_ALERT_ACTIONS],
      1440: [ALL_CREATED_ALERT_ACTIONS],
    },
    besideAt: [1440],
  },
  {
    title: "resolved alert",
    screenshot: "alert-hero-resolved",
    eventPage: ALERT_PAGE,
    query: RESOLVED_ALERT.query,
    labels: [DECLARE_INCIDENT, "Add Note"],
    besideFrom: "40rem",
    rows: {
      390: [[DECLARE_INCIDENT, "Add Note"]],
      768: [[DECLARE_INCIDENT, "Add Note"]],
      1024: [[DECLARE_INCIDENT, "Add Note"]],
      1280: [[DECLARE_INCIDENT, "Add Note"]],
      1440: [[DECLARE_INCIDENT, "Add Note"]],
    },
    besideAt: [1280, 1440],
  },
  {
    title: "created incident",
    screenshot: "incident-hero-created",
    eventPage: INCIDENT_PAGE,
    query: "state=created",
    labels: ["Acknowledge", "Resolve", "Post Update"],
    besideFrom: "50rem",
    rows: {
      390: [["Acknowledge", "Resolve"], ["Post Update"]],
      768: [["Acknowledge", "Resolve"], ["Post Update"]],
      1024: [["Acknowledge", "Resolve", "Post Update"]],
      1280: [["Acknowledge", "Resolve", "Post Update"]],
      1440: [["Acknowledge", "Resolve", "Post Update"]],
    },
    besideAt: [1280, 1440],
  },
];

// EventHeaderLayout's EVENT_HEADER_PHONE_WIDTH_REM: narrower is a phone's header.
const PHONE_HEADER_WIDTH_REM: number = 36;

test.describe("the header's top row, by its own width", () => {
  for (const layoutCase of HERO_LAYOUT_CASES) {
    for (const width of HERO_WIDTHS) {
      const isBeside: boolean = layoutCase.besideAt.includes(width);
      test(`${layoutCase.title} header at ${width}px: the actions sit ${
        isBeside ? "beside the pills" : "under them"
      }, whole and inside the header`, async ({ page }: { page: Page }) => {
        await page.setViewportSize({ width, height: 900 });
        await openReady(page, layoutCase.eventPage, layoutCase.query);
        await waitForProductionFont(page);

        const labels: Array<string> = [...layoutCase.labels];
        await expect(heroActions(page).getByRole("button")).toHaveText(labels);
        await expect(hero(page)).toHaveAttribute(
          "data-actions-beside-from",
          layoutCase.besideFrom,
        );
        expect(await isHeroBeside(page), "beside the pills").toBe(isBeside);

        await expectHeaderAtItsWidth(page, `${width}px`);

        const rows: Array<Array<string>> = await heroActionRows(page);
        expect(rows, `rows at ${width}px`).toEqual(layoutCase.rows[width]);
        // Wrapping keeps the reading order: state actions, then Declare Incident.
        expect(
          rows.reduce(
            (all: Array<string>, row: Array<string>): Array<string> => {
              return all.concat(row);
            },
            [],
          ),
        ).toEqual(labels);

        /*
         * Every row ends at the end of the actions, but the quiet one of a
         * phone's header: there the first of them starts under the buttons,
         * its icon at their edge.
         */
        const isPhoneHeader: boolean =
          (await heroQueryWidth(page)) < PHONE_HEADER_WIDTH_REM * PX_PER_REM;
        for (const row of rows) {
          const [actions, first, last, firstIcon] = (await documentBoxes(page, [
            heroActions(page),
            heroActionButton(page, row[0]!),
            heroActionButton(page, row[row.length - 1]!),
            heroActionButton(page, row[0]!).locator("svg").first(),
          ])) as [Box, Box, Box, Box];
          const isOfButtons: boolean = STATE_ACTIONS.includes(row[0]!);
          const at: string = `row "${row.join(", ")}" at ${width}px`;

          if (isPhoneHeader && !isOfButtons) {
            expect(
              Math.abs(firstIcon.x - actions.x),
              `${at} starts under the buttons`,
            ).toBeLessThanOrEqual(1);
            continue;
          }

          expect(
            Math.abs(last.x + last.width - (actions.x + actions.width)),
            `${at} ends where the actions do`,
          ).toBeLessThanOrEqual(1);

          if (isPhoneHeader) {
            // The buttons share the whole row, one alone on it all of it.
            expect(
              Math.abs(first.x - actions.x),
              `${at} fills it`,
            ).toBeLessThanOrEqual(1);
          }
        }

        await page.mouse.move(0, 0);
        await screenshotElement(
          hero(page),
          `${layoutCase.screenshot}-${width}`,
        );
      });
    }
  }

  test("the actions move beside the pills once the header is as wide as they need, not a pixel earlier", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, ALERT_PAGE, CREATED_ALERT.query);
    await waitForProductionFont(page);
    await expect(hero(page)).toHaveAttribute(
      "data-actions-beside-from",
      "60rem",
    );
    const switchAt: number = 60 * PX_PER_REM;
    // How much of the window is not the header: the side menu and the margins.
    const around: number = 1280 - (await heroQueryWidth(page));

    // One pixel short: the widest header that keeps them under the pills.
    await page.setViewportSize({ width: around + switchAt - 1, height: 900 });
    await expect
      .poll(async (): Promise<number> => {
        return heroQueryWidth(page);
      })
      .toBe(switchAt - 1);
    const under: HeroTopRowBoxes = await heroTopRowBoxes(page);
    expectActionsUnderPills(under, `${switchAt - 1}px`);
    expect(await heroActionRows(page)).toEqual([ALL_CREATED_ALERT_ACTIONS]);
    const underHeight: number = (await documentBox(hero(page))).height;

    // At the width they need, the same page draws them beside the pills.
    await page.setViewportSize({ width: around + switchAt, height: 900 });
    await expect
      .poll(async (): Promise<number> => {
        return heroQueryWidth(page);
      })
      .toBe(switchAt);
    const beside: HeroTopRowBoxes = await heroTopRowBoxes(page);
    expectActionsBesidePills(beside, `${switchAt}px`);
    expect(await heroActionRows(page)).toEqual([ALL_CREATED_ALERT_ACTIONS]);
    await expectHeroButtonsWhole(page, `${switchAt}px`);
    // Their own row is gone, so the header is shorter.
    expect(
      (await documentBox(hero(page))).height,
      "the header beside the pills",
    ).toBeLessThan(underHeight - TOP_ROW_GAP_Y);
  });

  /*
   * The page's heading is the one place that names the record: a long name
   * takes the lines it needs there, and the header under it is laid out as
   * it is for any other.
   */
  for (const { width, lines } of [
    { width: 390, lines: 3 },
    { width: 1024, lines: 1 },
    { width: 1280, lines: 1 },
  ]) {
    test(`a long alert title at ${width}px reads whole over the header, in as many lines as it needs, and the actions keep their rows`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await openReady(
        page,
        LONG_TITLE_ALERT_PAGE,
        `${CREATED_ALERT.query}&title=long`,
      );
      await waitForProductionFont(page);
      await expect(heroActions(page).getByRole("button")).toHaveText([
        ...ALL_CREATED_ALERT_ACTIONS,
      ]);

      await expectHeaderAtItsWidth(page, `${width}px`);
      expect(
        await recordHeading(page).evaluate((heading: Element): number => {
          return Math.round(
            heading.getBoundingClientRect().height /
              parseFloat(window.getComputedStyle(heading).lineHeight),
          );
        }),
        "the heading's lines",
      ).toBe(lines);
      expect(await heroActionRows(page)).toEqual(
        width === 390
          ? [
              ["Acknowledge", "Resolve"],
              [DECLARE_INCIDENT, "Add Note"],
            ]
          : [ALL_CREATED_ALERT_ACTIONS],
      );
      await page.mouse.move(0, 0);
      await screenshotElement(hero(page), `alert-hero-long-title-${width}`);
    });
  }

  test("on a phone an acknowledged alert keeps Declare Incident's whole label", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * The quiet actions are each as wide as their words: sharing their row
     * evenly would cut "Declare Incident" short.
     */
    await page.setViewportSize({ width: 390, height: 900 });
    await openReady(page, ALERT_PAGE, ACKNOWLEDGED_ALERT.query);
    await waitForProductionFont(page);
    await expect(heroActions(page).getByRole("button")).toHaveText([
      ...ACKNOWLEDGED_ALERT.stateActions,
      DECLARE_INCIDENT,
      "Add Note",
    ]);
    expect(
      await isOverflowing(declareIncidentButton(page).locator("span.truncate")),
      "Declare Incident is cut off",
    ).toBe(false);
  });
});

interface HeaderKind {
  // Test title: "a new incident's".
  name: string;
  // Screenshot name.
  screenshot: string;
  eventPage: EventPage;
  query: string;
  // The buttons the header offers, the main one's chevron among them.
  buttonCount: number;
}

// Each kind of header, with something to do, and one with more states.
const HEADER_KINDS: ReadonlyArray<HeaderKind> = [
  {
    name: "a new incident's",
    screenshot: "incident",
    eventPage: INCIDENT_PAGE,
    query: "state=created",
    buttonCount: 3,
  },
  {
    name: "a new alert's",
    screenshot: "alert",
    eventPage: ALERT_PAGE,
    query: "state=created",
    buttonCount: 4,
  },
  {
    name: "a new incident episode's",
    screenshot: "incident-episode",
    eventPage: INCIDENT_EPISODE_PAGE,
    query: "state=created",
    // Acknowledge, Resolve, and Post Update.
    buttonCount: 3,
  },
  {
    name: "a new alert episode's",
    screenshot: "alert-episode",
    eventPage: ALERT_EPISODE_PAGE,
    query: "state=created",
    /*
     * Acknowledge, Resolve, Declare Incident - which escalates the
     * episode's alerts into one incident (#13428), as an alert's header
     * does - and Add Note.
     */
    buttonCount: 4,
  },
  {
    name: "a scheduled maintenance event's",
    screenshot: "scheduled-maintenance",
    eventPage: SCHEDULED_MAINTENANCE_PAGE,
    query: "",
    // Mark as Ongoing and its chevron, Mark as Ended, and Post Update.
    buttonCount: 4,
  },
  {
    name: "an incident's in a project with states of its own",
    screenshot: "incident-own-states",
    eventPage: INCIDENT_PAGE,
    query: "states=many&state=ongoing",
    // Mark as Identified and its chevron, Resolve, and Post Update.
    buttonCount: 4,
  },
];

// Phone, tablet and laptops beside the side menu, and a wide screen.
const HEADER_WIDTHS: ReadonlyArray<number> = [390, 768, 1024, 1280, 1440];

const HEADER_LANGUAGES: ReadonlyArray<{ code: string; name: string }> = [
  { code: "en", name: "English" },
  { code: "de", name: "German" },
  { code: "fa", name: "Persian" },
  { code: "ja", name: "Japanese" },
];

// Opens a header in a language and a theme, settled: nothing moves after.
async function openHeader(
  page: Page,
  kind: HeaderKind,
  language: string,
  theme: string,
): Promise<void> {
  const query: string = [
    kind.query,
    language === "en" ? "" : `lang=${language}`,
    theme === "dark" ? "theme=dark" : "",
  ]
    .filter((part: string): boolean => {
      return part.length > 0;
    })
    .join("&");

  if (language === "en") {
    await openReady(page, kind.eventPage, query);
  } else {
    // The page's own words are another language's: wait for its records.
    await open(page, kind.eventPage.path, query);
    await expect(recordHeading(page)).toHaveText(kind.eventPage.pageTitle, {
      timeout: 30000,
    });
    if (kind.eventPage.whatHappened) {
      await expect(hero(page).getByTestId("event-owners")).toBeVisible({
        timeout: 30000,
      });
      await expectWhatHappenedSettled(page);
    }
  }

  await expect(heroActionsGroup(page).getByRole("button")).toHaveCount(
    kind.buttonCount,
    { timeout: 30000 },
  );
  // The group is named in the reader's language.
  if (language !== "en") {
    await expect(heroActionsGroup(page)).not.toHaveAttribute(
      "aria-label",
      "Event actions",
    );
  }
  // Every fact the page names.
  await expect(
    hero(page).getByTestId("event-status-facts").locator(":scope > div"),
  ).toHaveCount(kind.eventPage.facts.length, { timeout: 30000 });
  await waitForProductionFont(page);
}

interface HeaderColours {
  // The card's own surface.
  surface: string;
  // Panels inside the card as light as a light theme's (dark theme only).
  lightPanels: Array<string>;
  // Words that read at less than 4.5:1 on what they are drawn on.
  unreadable: Array<string>;
}

/*
 * What the header's words are drawn on, every layer of it, from the card
 * up: its own surface, a band's wash, a button's fill. The pills take their
 * colours from the record's own state and severity, so they are left out.
 */
async function headerColours(page: Page): Promise<HeaderColours> {
  return hero(page).evaluate((header: Element): HeaderColours => {
    type Rgba = [number, number, number, number];

    const parse: (color: string) => Rgba = (color: string): Rgba => {
      // A colour mixed in CSS: color(srgb 0.1 0.2 0.3 / 0.5).
      const srgb: RegExpMatchArray | null = color.match(
        /^color\(srgb ([\d.e-]+) ([\d.e-]+) ([\d.e-]+)(?: \/ ([\d.e-]+))?\)$/,
      );
      if (srgb) {
        return [
          Number(srgb[1]) * 255,
          Number(srgb[2]) * 255,
          Number(srgb[3]) * 255,
          srgb[4] === undefined ? 1 : Number(srgb[4]),
        ];
      }
      const parts: Array<number> = (color.match(/[\d.]+/g) || []).map(Number);
      return [
        parts[0] || 0,
        parts[1] || 0,
        parts[2] || 0,
        parts.length > 3 ? parts[3]! : 1,
      ];
    };
    const over: (top: Rgba, bottom: Rgba) => Rgba = (
      top: Rgba,
      bottom: Rgba,
    ): Rgba => {
      const alpha: number = top[3];
      return [
        top[0] * alpha + bottom[0] * (1 - alpha),
        top[1] * alpha + bottom[1] * (1 - alpha),
        top[2] * alpha + bottom[2] * (1 - alpha),
        1,
      ];
    };
    const luminance: (color: Rgba) => number = (color: Rgba): number => {
      const channel: (value: number) => number = (value: number): number => {
        const c: number = value / 255;
        return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
      };
      return (
        0.2126 * channel(color[0]) +
        0.7152 * channel(color[1]) +
        0.0722 * channel(color[2])
      );
    };
    const contrast: (a: Rgba, b: Rgba) => number = (
      a: Rgba,
      b: Rgba,
    ): number => {
      const first: number = luminance(a);
      const second: number = luminance(b);
      return (
        (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05)
      );
    };
    // What an element is drawn on: every background from the card up to it.
    const backdrop: (element: Element) => Rgba = (element: Element): Rgba => {
      const layers: Array<Rgba> = [];
      let current: Element | null = element;
      while (current) {
        layers.unshift(parse(window.getComputedStyle(current).backgroundColor));
        if (current === header) {
          break;
        }
        current = current.parentElement;
      }
      let color: Rgba = [255, 255, 255, 1];
      for (const layer of layers) {
        color = over(layer, color);
      }
      return color;
    };
    const isShown: (element: Element) => boolean = (
      element: Element,
    ): boolean => {
      const rect: DOMRect = element.getBoundingClientRect();
      const style: CSSStyleDeclaration = window.getComputedStyle(element);
      return (
        rect.width > 1 &&
        rect.height > 1 &&
        style.visibility !== "hidden" &&
        style.opacity !== "0"
      );
    };

    const surface: Rgba = parse(
      window.getComputedStyle(header).backgroundColor,
    );
    const isDark: boolean = document.documentElement.classList.contains("dark");
    const lightPanels: Array<string> = [];
    const unreadable: Array<string> = [];

    // Drawn over a picture or a gradient: what is behind it cannot be read here.
    const isOverImage: (element: Element) => boolean = (
      element: Element,
    ): boolean => {
      let current: Element | null = element;
      while (current && current !== header) {
        if (window.getComputedStyle(current).backgroundImage !== "none") {
          return true;
        }
        current = current.parentElement;
      }
      return false;
    };

    for (const element of Array.from(header.querySelectorAll("*"))) {
      /*
       * The pills take the record's own colours, and an avatar's initials
       * are decoration (aria-hidden) on the person's own picture or tile.
       */
      if (
        element.closest("[data-testid='pill']") ||
        element.closest("[aria-hidden='true']") ||
        isOverImage(element) ||
        !isShown(element)
      ) {
        continue;
      }
      const background: Rgba = parse(
        window.getComputedStyle(element).backgroundColor,
      );
      if (
        isDark &&
        background[3] > 0 &&
        luminance(backdrop(element)) > 0.4 &&
        !element.closest("img")
      ) {
        lightPanels.push(
          `${element.tagName.toLowerCase()} "${(element.textContent || "")
            .trim()
            .slice(0, 40)}"`,
        );
      }
      const ownText: string = Array.from(element.childNodes)
        .filter((node: ChildNode): boolean => {
          return node.nodeType === Node.TEXT_NODE;
        })
        .map((node: ChildNode): string => {
          return node.textContent || "";
        })
        .join("")
        .trim();
      if (!ownText) {
        continue;
      }
      const style: CSSStyleDeclaration = window.getComputedStyle(element);
      const behind: Rgba = backdrop(element);
      const ratio: number = contrast(over(parse(style.color), behind), behind);
      if (ratio < 4.5) {
        unreadable.push(`"${ownText.slice(0, 40)}" at ${ratio.toFixed(2)}:1`);
      }
    }

    return {
      surface: `rgb(${surface[0]}, ${surface[1]}, ${surface[2]})`,
      lightPanels,
      unreadable,
    };
  });
}

test.describe("the header, by its own width", () => {
  /*
   * Each kind of header, in each language, at five widths: whatever the
   * words, the actions are beside the pills exactly from the width the
   * header says they need and under them below it, never wrapped beside the
   * pills, never cut - and every word reads.
   */
  for (const kind of HEADER_KINDS) {
    for (const language of HEADER_LANGUAGES) {
      test(`${kind.name} header in ${language.name} at ${HEADER_WIDTHS.join(
        ", ",
      )}px`, async ({ page }: { page: Page }) => {
        await page.setViewportSize({ width: 1280, height: 900 });
        await openHeader(page, kind, language.code, "light");

        for (const width of HEADER_WIDTHS) {
          await page.setViewportSize({ width, height: 900 });
          const at: string = `${language.code} ${width}px`;
          await expectHeaderAtItsWidth(page, at);
          expect((await headerColours(page)).unreadable, at).toEqual([]);
          await page.mouse.move(0, 0);
          await screenshotElement(
            hero(page),
            `event-header-${kind.screenshot}-${language.code}-${width}`,
          );
        }
      });
    }

    test(`${kind.name} header in the dark theme: the dark card, no light panel on it, every word readable`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openHeader(page, kind, "en", "dark");

      for (const width of [1280, 390]) {
        await page.setViewportSize({ width, height: 900 });
        const at: string = `dark ${width}px`;
        const colours: HeaderColours = await headerColours(page);
        expect(
          relativeLuminance(colours.surface),
          `${at}: the card`,
        ).toBeLessThan(0.05);
        expect(colours.lightPanels, `${at}: light panels`).toEqual([]);
        expect(colours.unreadable, `${at}: unreadable words`).toEqual([]);
        await expectHeaderAtItsWidth(page, at);
        await page.mouse.move(0, 0);
        await screenshotElement(
          hero(page),
          `event-header-${kind.screenshot}-dark-${width}`,
        );
      }
    });
  }

  for (const theme of ["light", "dark"]) {
    test(`the AI root cause analysis closes the incident's header in a band of its own, edge to edge (${theme})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openReady(
        page,
        INCIDENT_PAGE,
        theme === "dark" ? "theme=dark" : "",
      );
      await waitForProductionFont(page);

      const band: Locator = hero(page).getByTestId("event-header-notice");
      await expect(band).toHaveAttribute("data-tone", "ai");
      await expect(band).toContainText("AI root cause analysis");
      await expect(
        band.getByRole("button", { name: "View full report" }),
      ).toBeVisible();

      // The card's last piece, inside its 1px border, from edge to edge.
      const [header, box] = (await documentBoxes(page, [hero(page), band])) as [
        Box,
        Box,
      ];
      expect(
        Math.abs(box.x - (header.x + 1)),
        "band start",
      ).toBeLessThanOrEqual(1);
      expect(
        Math.abs(box.width - (header.width - 2)),
        "band width",
      ).toBeLessThanOrEqual(1);
      expect(
        Math.abs(box.y + box.height - (header.y + header.height - 1)),
        "band end",
      ).toBeLessThanOrEqual(1);
      // A hairline over it, and no box around it.
      expect(
        await band.evaluate((element: Element): Array<string> => {
          const style: CSSStyleDeclaration = window.getComputedStyle(element);
          return [
            style.borderTopWidth,
            style.borderRightWidth,
            style.borderBottomWidth,
            style.borderLeftWidth,
          ];
        }),
      ).toEqual(["1px", "0px", "0px", "0px"]);
      expect((await headerColours(page)).unreadable).toEqual([]);

      // View full report reads on the label's line, its words level with the label's.
      const middles: Array<number> = await band.evaluate(
        (element: Element): Array<number> => {
          const textMiddle: (root: Element) => number = (
            root: Element,
          ): number => {
            const range: Range = document.createRange();
            range.selectNodeContents(root);
            const box: DOMRect = range.getBoundingClientRect();
            return box.top + box.height / 2;
          };
          const label: Element = element.querySelector("h2")!;
          const report: Element = Array.from(
            element.querySelectorAll("button"),
          ).find((button: Element): boolean => {
            return (button.textContent || "").includes("View full report");
          })!;
          return [textMiddle(label), textMiddle(report)];
        },
      );
      expect(
        Math.abs(middles[0]! - middles[1]!),
        "View full report is level with the label",
      ).toBeLessThanOrEqual(0.5);

      await page.mouse.move(0, 0);
      await screenshotElement(hero(page), `event-header-ai-band-${theme}`);
    });
  }

  test("a maintenance event that missed its start says so in an amber band at the foot of its header", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "sm=overdue");
    await waitForProductionFont(page);

    const band: Locator = hero(page).getByTestId("event-header-notice");
    await expect(band).toHaveAttribute("data-tone", "warning");
    await expect(band).toContainText("Start overdue");
    await expect(band).toContainText(
      "Planned to start at Sep 14, 2026, 6:00 PM UTC, but it has not been marked as Ongoing yet.",
    );
    await expectHeroDuration(
      hero(page),
      `Start overdue by ${withUnit(20, "minutes")}`,
    );
    expect((await headerColours(page)).unreadable).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "event-header-maintenance-overdue");
  });

  /*
   * An event kept to the team until its publish time (#5249) says so in the
   * header's quiet band: not on its status pages yet, from when, and that
   * its subscribers are told then - with Publish Now, which asks first and
   * clears the time. Its Maintenance Details card lists the time and says
   * the 'scheduled' notification waits for it.
   */
  test("a maintenance event not published yet says so in its header, and Publish Now publishes it after asking (?publish=later)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    // Nobody has been told about it yet: no feed item says so.
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "publish=later", [
      "Acme Internal Status",
      "4 resources",
      "Mark as Ongoing",
      "Maintenance duration",
    ]);
    await waitForProductionFont(page);

    const band: Locator = hero(page).getByTestId("event-header-notice");
    await expect(band).toHaveAttribute("data-tone", "neutral");
    const notice: Locator = band.getByTestId(
      "scheduled-maintenance-publishing-notice",
    );
    await expect(notice).toContainText("Not on status pages yet");
    await expect(notice).toContainText(
      "It shows on its status pages from Sep 14, 2026, 7:30 PM UTC, when their subscribers are told it is scheduled.",
    );
    // The state actions stay where they were; the band holds its own.
    await expect(
      heroActions(page).getByRole("button", { name: "Mark as Ongoing" }),
    ).toBeVisible();

    const details: Locator = card(page, "Maintenance Details");
    await expect(
      details.getByTestId("scheduled-maintenance-publish-on-status-pages"),
    ).toHaveText("Sep 14, 2026, 7:30 PM UTC");
    await expect(details).toContainText("Sent when it is published");

    expect((await headerColours(page)).unreadable).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(
      hero(page),
      "event-header-maintenance-not-published-yet",
    );

    await notice.getByRole("button", { name: "Publish Now" }).click();
    const confirm: Locator = page.getByRole("dialog", {
      name: "Publish this event now?",
    });
    await expect(confirm).toContainText(
      "It shows on its status pages at once, and their subscribers are told it is scheduled.",
    );
    // Nothing is written until it is confirmed.
    expect((await fixture(page)).updates).toEqual([]);

    await confirm.getByRole("button", { name: "Publish Now" }).click();
    await expect(confirm).toHaveCount(0);

    expect((await fixture(page)).updates).toEqual([
      {
        modelName: "ScheduledMaintenance",
        id: SCHEDULED_MAINTENANCE_ID,
        data: { publishOnStatusPageAt: null },
      },
    ]);
    // Read again: published from now, so the band is gone.
    await expect(
      hero(page).getByTestId("scheduled-maintenance-publishing-notice"),
    ).toHaveCount(0);
    await expect(
      details.getByTestId("scheduled-maintenance-publish-on-status-pages"),
    ).toHaveCount(0);
  });

  /*
   * The band follows the header's own width (UI review of #5249): beside
   * the words on a wide header, Publish Now's label level with "Not on
   * status pages yet"; on a narrow one - a phone, or the header beside the
   * side menu at 768px - on the line under them. At the end of the band
   * either way, and sized to its label: as a NORMAL button it kept a dialog
   * footer's 12px margin and was pushed off both.
   */
  test("the band keeps Publish Now at its end: beside the words on a wide header, level with them, and under them on a narrow one (?publish=later)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "publish=later", [
      "Acme Internal Status",
      "Mark as Ongoing",
      "Maintenance duration",
    ]);
    await waitForProductionFont(page);

    const notice: Locator = hero(page).getByTestId(
      "scheduled-maintenance-publishing-notice",
    );

    for (const [width, isBeside] of [
      [1280, true],
      [1024, true],
      [768, false],
      [390, false],
    ] as Array<[number, boolean]>) {
      await page.setViewportSize({ width, height: 900 });
      await expect(notice).toBeVisible();

      const boxes: {
        contentLeft: number;
        contentRight: number;
        words: { left: number; right: number; bottom: number };
        button: { left: number; right: number; top: number; width: number };
        titleMiddle: number;
        labelMiddle: number;
      } = await notice.evaluate(
        (
          element: Element,
        ): {
          contentLeft: number;
          contentRight: number;
          words: { left: number; right: number; bottom: number };
          button: { left: number; right: number; top: number; width: number };
          titleMiddle: number;
          labelMiddle: number;
        } => {
          const band: Element = element.closest(
            "[data-testid=event-header-notice]",
          )!;
          const bandBox: DOMRect = band.getBoundingClientRect();
          const style: CSSStyleDeclaration = window.getComputedStyle(band);
          const words: DOMRect =
            element.firstElementChild!.getBoundingClientRect();
          const button: Element = element.querySelector(
            "[data-testid=scheduled-maintenance-publish-now]",
          )!;
          const buttonBox: DOMRect = button.getBoundingClientRect();
          const middleOf: (node: Node) => number = (node: Node): number => {
            const range: Range = document.createRange();
            range.selectNodeContents(node);
            const first: DOMRect = range.getClientRects()[0]!;
            return first.top + first.height / 2;
          };
          const label: Node = Array.from(button.childNodes).find(
            (node: Node): boolean => {
              return (
                node.nodeType === Node.TEXT_NODE &&
                (node.textContent || "").trim().length > 0
              );
            },
          )!;

          return {
            contentLeft: bandBox.left + parseFloat(style.paddingLeft),
            contentRight: bandBox.right - parseFloat(style.paddingRight),
            words: {
              left: words.left,
              right: words.right,
              bottom: words.bottom,
            },
            button: {
              left: buttonBox.left,
              right: buttonBox.right,
              top: buttonBox.top,
              width: buttonBox.width,
            },
            titleMiddle: middleOf(element.querySelector("p")!),
            labelMiddle: middleOf(label),
          };
        },
      );

      // At the band's end, at every width - never 12px in from it.
      expect(
        Math.abs(boxes.button.right - boxes.contentRight),
        `${width}px: Publish Now ends where the band's words may end`,
      ).toBeLessThanOrEqual(1);
      // Sized to its label, never stretched across a phone.
      expect(
        boxes.button.width,
        `${width}px: Publish Now is as wide as its label`,
      ).toBeLessThan((boxes.contentRight - boxes.contentLeft) / 2);
      expect(
        Math.abs(boxes.words.left - boxes.contentLeft),
        `${width}px: the words start the band`,
      ).toBeLessThanOrEqual(1);

      if (isBeside) {
        expect(
          boxes.button.left,
          `${width}px: Publish Now is beside the words`,
        ).toBeGreaterThan(boxes.words.right);
        expect(
          Math.abs(boxes.titleMiddle - boxes.labelMiddle),
          `${width}px: Publish Now's label is level with the band's title`,
        ).toBeLessThanOrEqual(0.5);
      } else {
        expect(
          boxes.button.top,
          `${width}px: Publish Now is on the line under the words`,
        ).toBeGreaterThanOrEqual(boxes.words.bottom);
      }

      await page.mouse.move(0, 0);
      await screenshotElement(
        hero(page),
        `event-header-maintenance-not-published-yet-${width}`,
      );
    }
  });

  test("a refused Publish Now says why in its dialog, and the event keeps waiting (?publish=later&fail=publish)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      SCHEDULED_MAINTENANCE_PAGE,
      "publish=later&fail=publish",
      ["Acme Internal Status", "Mark as Ongoing", "Maintenance duration"],
    );

    const notice: Locator = hero(page).getByTestId(
      "scheduled-maintenance-publishing-notice",
    );
    await notice.getByRole("button", { name: "Publish Now" }).click();

    const confirm: Locator = page.getByRole("dialog", {
      name: "Publish this event now?",
    });
    await confirm.getByRole("button", { name: "Publish Now" }).click();

    // The dialog stays, saying why, and nothing is read as published.
    await expect(confirm).toContainText(
      "This maintenance event could not be updated. Please try again.",
    );
    expect((await fixture(page)).updates).toEqual([
      {
        modelName: "ScheduledMaintenance",
        id: SCHEDULED_MAINTENANCE_ID,
        data: { publishOnStatusPageAt: null },
      },
    ]);
    await expect(
      confirm.getByRole("button", { name: "Publish Now" }),
    ).toBeEnabled();

    await confirm.getByRole("button", { name: "Cancel" }).click();
    await expect(confirm).toHaveCount(0);
    await expect(notice).toContainText("Not on status pages yet");
    await expect(
      card(page, "Maintenance Details").getByTestId(
        "scheduled-maintenance-publish-on-status-pages",
      ),
    ).toHaveText("Sep 14, 2026, 7:30 PM UTC");
  });

  test("the details say a reminder due before the event is published is not sent (?publish=later), and say nothing once it is (?publish=past)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "publish=later", [
      "Acme Internal Status",
      "Maintenance duration",
    ]);

    // The 1-hour reminder (19:20) comes before the publish time (19:30).
    const details: Locator = card(page, "Maintenance Details");
    await expect(details).toContainText(
      "Next reminder: Sep 14, 2026, 7:20 PM UTC",
    );
    await expect(
      details.getByTestId("scheduled-maintenance-next-reminder-not-sent"),
    ).toHaveText("Reminders due before the event is published are not sent.");

    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "publish=past", [
      "Acme Internal Status",
      "Maintenance duration",
    ]);
    await expect(
      card(page, "Maintenance Details").getByTestId(
        "scheduled-maintenance-publish-on-status-pages",
      ),
    ).toHaveText("Sep 14, 2026, 12:00 PM UTC");
    await expect(
      card(page, "Maintenance Details").getByTestId(
        "scheduled-maintenance-next-reminder-not-sent",
      ),
    ).toHaveCount(0);
  });

  test("a maintenance event whose publish time has come shows no band, and its details list the time (?publish=past)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "publish=past");

    await expect(hero(page).getByTestId("event-header-notice")).toHaveCount(0);
    await expect(
      card(page, "Maintenance Details").getByTestId(
        "scheduled-maintenance-publish-on-status-pages",
      ),
    ).toHaveText("Sep 14, 2026, 12:00 PM UTC");
  });

  test("someone who may not change an incident's state sees its state actions locked, each saying which permission (?role=alert-member)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, INCIDENT_PAGE, "state=created&role=alert-member", [
      "Rolling checkout-api back to 2026.09.14-1",
    ]);
    await waitForProductionFont(page);

    // What they pressed, in their words - not "create this Incident State Timeline".
    const reason: string =
      "You do not have permission to change this incident's state. You need this permission: Create Incident State Timeline.";
    await expect(heroActions(page).getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      "Post Update",
    ]);
    // No menu of other states to move it to either.
    await expect(
      hero(page).getByTestId("event-header-split-button"),
    ).toHaveCount(0);

    for (const action of ["incident-acknowledge-btn", "incident-resolve-btn"]) {
      const button: Locator = hero(page).locator(`#${action}`);
      const wrapper: Locator = hero(page).getByTestId(
        `${action}-disabled-wrapper`,
      );
      await expect(button).toBeDisabled();
      await expect(button).toHaveCSS("opacity", "0.5");
      await expect(wrapper).toHaveAttribute("tabindex", "0");
      await wrapper.hover();
      await expect(page.getByRole("tooltip")).toHaveText(reason);
      await wrapper.click();
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await page.evaluate((): void => {
        (document.activeElement as HTMLElement | null)?.blur();
      });
      await page.mouse.move(0, 0);
      await expect(page.getByRole("tooltip")).toHaveCount(0);
    }

    // Locked, they still lay out as the buttons they would be.
    await expectHeaderAtItsWidth(page, "locked 1280px");
    expect((await fixture(page)).creates).toEqual([]);
    // Nor is Add owners offered: an Alert Member may not add an incident's owners.
    await expect(ownersFact(page).getByTestId("event-person-name")).toHaveText([
      "Checkout SRE",
      "Sam Rivera",
    ]);
    await expect(ownersFact(page).getByRole("link")).toHaveCount(0);
    await expect(ownersFact(page).getByRole("button")).toHaveCount(0);
  });

  /*
   * The facts side by side share their rows: a label that wraps makes the
   * row's label line taller for all of them, every value of the row starts
   * on one line and each label sits right above its value. On a phone
   * "INCIDENT COMMANDER" wraps, and the commander's name sat a line lower
   * than the owners beside it.
   */
  for (const language of ["en", "de"]) {
    test(`the facts of a row start on one line even where a label wraps (${language}, 390px)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 390, height: 900 });
      await open(
        page,
        INCIDENT_PATH,
        language === "de" ? "state=ongoing&lang=de" : "state=ongoing",
      );
      await expect(
        commanderFact(page).getByTestId("event-person-name"),
      ).toHaveText(["Maya Chen"], { timeout: 30000 });
      await expect(ownersFact(page)).toBeVisible();
      await waitForProductionFont(page);

      const commander: Locator = commanderFact(page);
      const [owners, tops] = (await factTextTopsInOneFrame([
        ownersFact(page),
        commander,
      ])) as [
        {
          label: number;
          value: number;
          height: number;
          labelHeight: number;
          labelBottom: number;
        },
        {
          label: number;
          value: number;
          height: number;
          labelHeight: number;
          labelBottom: number;
        },
      ];

      // The commander's label takes two lines; the owners', one.
      expect(tops.labelHeight).toBeGreaterThan(owners.labelHeight + 8);
      // Each label right above its value, at the foot of the shared row.
      expect(
        Math.abs(owners.labelBottom - tops.labelBottom),
      ).toBeLessThanOrEqual(0.5);
      // And the values on one line.
      expect(
        Math.abs(tops.value - owners.value),
        "the commander's name is level with the first owner's",
      ).toBeLessThanOrEqual(0.5);
      await page.mouse.move(0, 0);
      await screenshotElement(
        hero(page),
        `event-header-facts-row-${language}-390`,
      );
    });
  }

  /*
   * People are listed one a line, as monitors are, at every width - never
   * two names side by side and a third under them - and on an open record
   * the list ends with Add, the same control as on a record nobody owns.
   */
  for (const width of [1280, 1024, 390]) {
    test(`an open incident's owners, one a line, end with Add (${width}px)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await openReady(page, INCIDENT_PAGE, "state=ongoing&owners=many");
      await waitForProductionFont(page);

      const owners: Locator = ownersFact(page);
      const lines: Array<{ left: number; top: number }> = await owners
        .locator(":scope > *")
        .evaluateAll(
          (elements: Array<Element>): Array<{ left: number; top: number }> => {
            return elements.map((element: Element) => {
              const box: DOMRect = element.getBoundingClientRect();
              return { left: box.left, top: box.top };
            });
          },
        );

      // Three people, +3 more, then Add: five lines, one under another.
      expect(lines).toHaveLength(5);
      for (let index: number = 1; index < lines.length; index++) {
        expect(lines[index]!.top, `line ${index + 1}`).toBeGreaterThan(
          lines[index - 1]!.top + 16,
        );
      }

      const add: Locator = owners.getByRole("button", { name: "Add owners" });
      await expect(add).toHaveAttribute("data-testid", "event-owners-add-more");
      await expect(add).toHaveAttribute("title", "Add owners");
      await expect(add).toHaveAttribute("aria-haspopup", "dialog");
      await expect(add).toHaveAttribute("aria-expanded", "false");
      // Visibly "Add", as on a record nobody owns; heard as "Add owners".
      await expect(
        add.locator(":scope > [aria-hidden='true']").last(),
      ).toHaveText("Add");
      await expectEmptyPlace(add);
      // The list's last line, its circle under the avatars.
      expect(
        await owners.evaluate((element: Element): boolean => {
          return Boolean(
            element.lastElementChild?.querySelector(
              ":scope > [data-testid='event-owners-add-more']",
            ),
          );
        }),
      ).toBe(true);
      const [avatar, place] = (await documentBoxes(page, [
        owners
          .getByTestId("event-owner")
          .first()
          .locator(":scope > span")
          .first(),
        add.getByTestId("event-empty-place"),
      ])) as [Box, Box];
      expect(Math.abs(place.x - avatar.x)).toBeLessThanOrEqual(1);

      await page.mouse.move(0, 0);
      await screenshotElement(hero(page), `event-header-owners-add-${width}`);

      /*
       * Add opens the Add owners list right there - nobody leaves the page
       * to add an owner - with whoever owns it already left out: of the
       * project's four people and four teams, Maya Chen and Payments.
       */
      await add.click();
      const list: Locator = addOwnersList(page);
      await expect(list).toBeVisible();
      await expect(add).toHaveAttribute("aria-expanded", "true");
      await expect
        .poll(async (): Promise<Array<string>> => {
          return listedNames(list);
        })
        .toEqual(["Maya Chen", "Payments"]);
      await expectListWhole(page, list);
      expect(new URL(page.url()).pathname).toBe(INCIDENT_PATH);
      await expect(page.getByTestId("stub-page")).toHaveCount(0);
    });
  }

  test("the strip's line is walked as far as the record has come, and only the state it is in has a colour", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, INCIDENT_PAGE, "state=ongoing");

    // Created: left. Acknowledged: here, in its own colour. Resolved: ahead.
    expect(await stripLooks(page)).toEqual([
      { dot: LINE_WALKED, line: LINE_WALKED, weight: "500" },
      { dot: "rgb(245, 158, 11)", line: LINE_AHEAD, weight: "600" },
      { dot: HOLLOW, line: null, weight: "400" },
    ]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * The next state
 * ---------------------------------------------------------------------------
 *
 * #16340: a project can put states of its own between Acknowledged and
 * Resolved. The header's main button is then the state that comes next in
 * that order - the one its strip shows next - with Resolve on a button of
 * its own beside it, and every other state under the main button's chevron.
 * It used to offer Resolve alone, one state too far, and keep the project's
 * own state in the ⋯ menu.
 */

interface NextStateCase {
  title: string;
  screenshot: string;
  eventPage: EventPage;
  query: string;
  // Every button of the header, in order, the chevron as "Change State".
  buttons: ReadonlyArray<string>;
  // The states under the chevron, in order; none has no chevron.
  menu: ReadonlyArray<string>;
}

const NEXT_STATE_CASES: ReadonlyArray<NextStateCase> = [
  {
    title: "an acknowledged incident with one state in between",
    screenshot: "incident-one",
    eventPage: INCIDENT_PAGE,
    query: "states=one&state=ongoing",
    buttons: ["Mark as Stable", "Resolve", "Post Update"],
    menu: [],
  },
  {
    title: "an acknowledged alert with one state in between",
    screenshot: "alert-one",
    eventPage: ALERT_PAGE,
    query: "states=one&state=ongoing",
    buttons: ["Mark as Stable", "Resolve", DECLARE_INCIDENT, "Add Note"],
    menu: [],
  },
  {
    title: "an acknowledged incident episode with one state in between",
    screenshot: "incident-episode-one",
    eventPage: INCIDENT_EPISODE_PAGE,
    query: "states=one&state=ongoing",
    buttons: ["Mark as Stable", "Resolve", "Post Update"],
    menu: [],
  },
  {
    title: "an acknowledged alert episode with one state in between",
    screenshot: "alert-episode-one",
    eventPage: ALERT_EPISODE_PAGE,
    query: "states=one&state=ongoing",
    buttons: ["Mark as Stable", "Resolve", DECLARE_INCIDENT, "Add Note"],
    menu: [],
  },
  {
    // Acknowledging comes first: it is what stops the paging.
    title: "a new incident with several states",
    screenshot: "incident-created-many",
    eventPage: INCIDENT_PAGE,
    query: "states=many&state=created",
    buttons: ["Acknowledge", "Change State", "Resolve", "Post Update"],
    menu: [
      "Identified",
      "Stable",
      "Waiting for customer confirmation",
      "Closed",
    ],
  },
  {
    title: "an acknowledged incident with several states",
    screenshot: "incident-many",
    eventPage: INCIDENT_PAGE,
    query: "states=many&state=ongoing",
    buttons: ["Mark as Identified", "Change State", "Resolve", "Post Update"],
    menu: ["Stable", "Waiting for customer confirmation", "Closed"],
  },
  {
    title: "a resolved incident with a state after it",
    screenshot: "incident-resolved-many",
    eventPage: INCIDENT_PAGE,
    query: "states=many&state=resolved",
    buttons: ["Mark as Closed", "Post Update"],
    menu: [],
  },
  {
    title: "a maintenance event with a state before its start",
    screenshot: "scheduled-maintenance-many",
    eventPage: SCHEDULED_MAINTENANCE_PAGE,
    query: "states=many",
    buttons: [
      "Mark as Preparing",
      "Change State",
      "Mark as Ongoing",
      "Post Update",
    ],
    menu: ["Verifying", "Ended", "Completed"],
  },
  /*
   * #13775: the steps of a certificate's renewal are for the label
   * "certificate" alone. A record that has it walks down them; to any other
   * they are never the next state, nor one under the chevron.
   */
  {
    title: "a certificate's acknowledged alert, with steps for its label",
    screenshot: "alert-certificate",
    eventPage: ALERT_PAGE,
    query: "states=certificates&labels=certificate&state=ongoing",
    buttons: [
      "Mark as CSR sent to customer",
      "Change State",
      "Resolve",
      DECLARE_INCIDENT,
      "Add Note",
    ],
    menu: ["Certificate received", "Certificate deployed"],
  },
  {
    title: "any other acknowledged alert, which those steps are not for",
    screenshot: "alert-no-certificate",
    eventPage: ALERT_PAGE,
    query: "states=certificates&state=ongoing",
    buttons: ["Resolve", DECLARE_INCIDENT, "Add Note"],
    menu: [],
  },
  {
    title: "a certificate's acknowledged incident, with steps for its label",
    screenshot: "incident-certificate",
    eventPage: INCIDENT_PAGE,
    query: "states=certificates&labels=certificate&state=ongoing",
    buttons: [
      "Mark as CSR sent to customer",
      "Change State",
      "Resolve",
      "Post Update",
    ],
    menu: ["Certificate received", "Certificate deployed"],
  },
  {
    title: "any other acknowledged incident, which those steps are not for",
    screenshot: "incident-no-certificate",
    eventPage: INCIDENT_PAGE,
    query: "states=certificates&state=ongoing",
    buttons: ["Resolve", "Post Update"],
    menu: [],
  },
  {
    title: "a certificate's acknowledged episode, by the episode's own label",
    screenshot: "alert-episode-certificate",
    eventPage: ALERT_EPISODE_PAGE,
    query: "states=certificates&labels=certificate&state=ongoing",
    buttons: [
      "Mark as CSR sent to customer",
      "Change State",
      "Resolve",
      DECLARE_INCIDENT,
      "Add Note",
    ],
    menu: ["Certificate received", "Certificate deployed"],
  },
  {
    title: "any other acknowledged episode, which those steps are not for",
    screenshot: "incident-episode-no-certificate",
    eventPage: INCIDENT_EPISODE_PAGE,
    query: "states=certificates&state=ongoing",
    buttons: ["Resolve", "Post Update"],
    menu: [],
  },
];

async function openNextStateCase(
  page: Page,
  nextState: Pick<NextStateCase, "eventPage" | "query">,
): Promise<void> {
  await open(page, nextState.eventPage.path, nextState.query);
  await expect(recordHeading(page)).toHaveText(nextState.eventPage.pageTitle, {
    timeout: 30000,
  });
  await expect(heroActions(page)).toBeVisible({ timeout: 30000 });
  await waitForProductionFont(page);
}

// The names the header's buttons have, in the order a reader meets them.
async function heroButtonNames(page: Page): Promise<Array<string>> {
  return heroActions(page)
    .getByRole("button")
    .evaluateAll((buttons: Array<Element>): Array<string> => {
      return buttons.map((button: Element): string => {
        return (
          button.getAttribute("aria-label") ||
          (button.textContent || "").replace(/\s+/g, " ").trim()
        );
      });
    });
}

// Gives the alert a label, or takes one off, where a person does: its details card.
async function editAlertLabels(
  page: Page,
  change: { add?: string; remove?: string },
): Promise<void> {
  await card(page, ALERT_PAGE.detailsCard)
    .getByTestId("card-header-actions")
    .getByRole("button", { name: "Edit" })
    .click();
  const dialog: Locator = page.getByRole("dialog");
  await dialog.getByRole("button", { name: /^More fields/ }).click();

  if (change.remove) {
    await dialog
      .getByRole("button", { name: `Remove ${change.remove}`, exact: true })
      .click();
  }
  if (change.add) {
    await dialog.getByRole("combobox").last().click();
    await page.getByRole("option", { name: change.add, exact: true }).click();
  }

  await dialog
    .getByTestId("modal-footer")
    .getByRole("button", { name: "Save Changes" })
    .click();
  await expect(dialog).toHaveCount(0);
}

/*
 * Back from the details card to the header's own buttons: down there the bar
 * that follows a reader has them a second time.
 */
async function scrollToHeader(page: Page): Promise<void> {
  await page.evaluate((): void => {
    window.scrollTo(0, 0);
  });
  await expect(page.getByTestId("event-sticky-command-bar")).toHaveCount(0);
}

test.describe("a record's next state is its header's main button", () => {
  for (const nextState of NEXT_STATE_CASES) {
    test(`${nextState.title}: ${nextState.buttons.join(", ")}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openNextStateCase(page, nextState);

      expect(await heroButtonNames(page)).toEqual([...nextState.buttons]);
      await expectHeaderAtItsWidth(page, nextState.title);

      const chevron: Locator = heroActions(page).getByRole("button", {
        name: "Change State",
        exact: true,
      });
      if (nextState.menu.length === 0) {
        await expect(chevron).toHaveCount(0);
        await screenshotElement(
          hero(page),
          `next-state-${nextState.screenshot}`,
        );
        return;
      }

      await expect(chevron).toHaveAttribute("aria-haspopup", "menu");
      await chevron.click();
      const menu: Locator = page.getByRole("menu");
      await expect(menu).toBeVisible();
      // Drawn in capitals, by its style.
      await expect(menu).toContainText("Change state to", { ignoreCase: true });
      await expect(menu.getByRole("menuitem")).toHaveText([...nextState.menu]);
      // The whole menu is on the screen, not cut off by the card.
      const [box] = (await documentBoxes(page, [menu])) as [Box];
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(1280);
      await screenshot(page, `next-state-${nextState.screenshot}`, {
        fullPage: false,
      });

      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);
      await expect(chevron).toBeFocused();
    });
  }

  test("the main button is the state its strip shows next, and pressing it moves the incident there, then on to Resolve", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openNextStateCase(page, {
      eventPage: INCIDENT_PAGE,
      query: "states=one&state=ongoing",
    });

    const next: Locator = hero(page)
      .getByTestId("event-state-track")
      .locator("li[aria-current='step'] + li");
    await expect(next).toContainText("Stable");

    await heroActions(page)
      .getByRole("button", { name: "Mark as Stable" })
      .click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Mark Incident as Stable",
    });
    await expect(dialog).toBeVisible();
    expect((await fixture(page)).creates).toEqual([]);
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Mark as Stable", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    await expect(currentState(page)).toHaveText("Stable");
    await expect
      .poll((): Promise<Array<string>> => {
        return heroButtonNames(page);
      })
      .toEqual(["Resolve", "Post Update"]);
    const moves: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "IncidentStateTimeline";
      },
    );
    expect(moves).toHaveLength(1);
  });

  /*
   * #13775: which states a record walks down follows its labels, as they are
   * now: a label given to it on the page brings the states that are for it
   * into the strip and the buttons at once, and taking it off again takes
   * them away - all but the state the record is in, which it keeps.
   */
  test("the states for a label come and go with the record's labels, and it keeps the one it is in", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openNextStateCase(page, {
      eventPage: ALERT_PAGE,
      query: "states=certificates&state=ongoing",
    });
    const names: Locator = stateStrip(page).getByTestId(
      "event-state-track-name",
    );
    const barsNextState: Locator = page
      .getByTestId("event-sticky-command-bar")
      .getByRole("button", { name: "Mark as CSR sent to customer" });

    await expect(names).toHaveText(["Created", "Acknowledged", "Resolved"]);

    await editAlertLabels(page, { add: "certificate" });
    await expect(barsNextState).toBeVisible();
    await scrollToHeader(page);
    await expect(names).toHaveText([
      "Created",
      "Acknowledged",
      "CSR sent to customer",
      "Certificate received",
      "Certificate deployed",
      "Resolved",
    ]);
    await expect
      .poll((): Promise<Array<string>> => {
        return heroButtonNames(page);
      })
      .toEqual([
        "Mark as CSR sent to customer",
        "Change State",
        "Resolve",
        DECLARE_INCIDENT,
        "Add Note",
      ]);

    await heroActions(page)
      .getByRole("button", { name: "Mark as CSR sent to customer" })
      .click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Mark Alert as CSR sent to customer",
    });
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Mark as CSR sent to customer" })
      .click();
    await expect(dialog).toHaveCount(0);
    await expect(currentState(page)).toHaveText("CSR sent to customer");

    await editAlertLabels(page, { remove: "certificate" });
    await scrollToHeader(page);
    await expect(names).toHaveText([
      "Created",
      "Acknowledged",
      "CSR sent to customer",
      "Resolved",
    ]);
    await expect
      .poll((): Promise<Array<string>> => {
        return heroButtonNames(page);
      })
      .toEqual(["Resolve", DECLARE_INCIDENT, "Add Note"]);
  });

  test("the keys do what the buttons do: N opens the next state, R resolves", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openNextStateCase(page, {
      eventPage: ALERT_PAGE,
      query: "states=one&state=ongoing",
    });

    for (const [key, title] of [
      ["n", "Mark Alert as Stable"],
      ["r", "Resolve Alert"],
    ] as const) {
      await page.keyboard.press(key);
      const dialog: Locator = page.getByRole("dialog", { name: title });
      await expect(dialog, `${key} opens its dialog`).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
    }
    expect((await fixture(page)).creates).toEqual([]);
  });

  /*
   * The bar that follows the reader down the page has the same buttons, at
   * the same names, and room for whatever they are called: the long one is
   * cut before Resolve is, and nothing leaves the screen.
   */
  for (const width of [390, 768, 1280]) {
    test(`scrolled down at ${width}px, a long state name leaves Resolve whole and the bar on the screen`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 800 });
      await openNextStateCase(page, {
        eventPage: INCIDENT_PAGE,
        query: "states=many&state=ongoing",
      });

      // From Acknowledged straight to Stable, through the chevron.
      await heroActions(page)
        .getByRole("button", { name: "Change State", exact: true })
        .click();
      await page.getByRole("menuitem", { name: "Stable", exact: true }).click();
      const dialog: Locator = page.getByRole("dialog", {
        name: "Mark Incident as Stable",
      });
      await dialog
        .getByTestId("modal-footer")
        .getByRole("button", { name: "Mark as Stable", exact: true })
        .click();
      await expect(dialog).toHaveCount(0);

      const longName: string = "Mark as Waiting for customer confirmation";
      await expect(
        heroActions(page).getByRole("button", { name: longName }),
      ).toBeVisible();
      await expectHeaderAtItsWidth(page, `${width}px`);

      await page.evaluate((): void => {
        window.scrollTo(0, document.body.scrollHeight);
      });
      const bar: Locator = page.getByTestId("event-sticky-command-bar");
      await expect(bar).toBeVisible();

      const main: Locator = bar.getByRole("button", { name: longName });
      const resolve: Locator = bar.getByRole("button", { name: "Resolve" });
      const update: Locator = bar.getByRole("button", { name: "Post Update" });
      await expect(main).toHaveAttribute("title", longName);
      expect(
        await isOverflowing(resolve.locator("span.truncate")),
        "Resolve is cut",
      ).toBe(false);

      const boxes: Array<Box> = await documentBoxes(page, [
        bar.getByTestId("event-sticky-command-bar-number"),
        main,
        resolve,
        update,
      ]);
      for (let index: number = 0; index < boxes.length; index++) {
        const box: Box = boxes[index]!;
        expect(box.width, `piece ${index} has room`).toBeGreaterThan(20);
        expect(box.x, `piece ${index} is on the screen`).toBeGreaterThanOrEqual(
          index === 0 ? 0 : boxes[index - 1]!.x + boxes[index - 1]!.width,
        );
        expect(
          box.x + box.width,
          `piece ${index} is on the screen`,
        ).toBeLessThanOrEqual(width);
      }
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await screenshot(page, `next-state-command-bar-${width}`, {
        fullPage: false,
      });
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Scheduled maintenance
 * ---------------------------------------------------------------------------
 */

interface MaintenancePhase {
  sm: string;
  duration: string;
  actions: ReadonlyArray<string>;
  states: ReadonlyArray<StripState>;
  // The header's Maintenance window: when, and how long or how far it is.
  window: string;
  readyText: string;
  overdueNotice?: string | undefined;
}

// Its way through the states, up to the one it is in.
const maintenanceStates: (
  ongoing?: string,
  ended?: string,
) => ReadonlyArray<StripState> = (
  ongoing?: string,
  ended?: string,
): ReadonlyArray<StripState> => {
  const mover: string = "Jordan Patel";

  return [
    {
      name: "Scheduled",
      standing: ongoing ? "reached" : "current",
      time: "Sep 10, 9:00 AM UTC",
      mover,
    },
    ongoing
      ? {
          name: "Ongoing",
          standing: ended ? "reached" : "current",
          time: ongoing,
          mover,
        }
      : { name: "Ongoing", standing: "upcoming" },
    ended
      ? { name: "Ended", standing: "current", time: ended, mover }
      : { name: "Ended", standing: "upcoming" },
    { name: "Completed", standing: "upcoming" },
  ];
};

const MAINTENANCE_PHASES: ReadonlyArray<MaintenancePhase> = [
  {
    sm: "scheduled",
    duration: `Starts in ${withUnit(2, "hours")}`,
    actions: [
      "Mark as Ongoing",
      "Change State",
      "Mark as Ended",
      "Post Update",
    ],
    states: maintenanceStates(),
    window: `Sep 14, 8:20 PM – 9:20 PM UTC ${withUnit(1, "hour")}`,
    readyText: "Next reminder: Sep 14, 2026, 7:20 PM UTC",
  },
  {
    sm: "ongoing",
    duration: `In progress for ${withUnit(15, "minutes")}`,
    actions: ["Mark as Ended", "Change State", "Post Update"],
    // A day is said again only when it is another one.
    states: maintenanceStates("Sep 14, 6:05 PM"),
    window: `Sep 14, 6:05 PM – 7:05 PM UTC ${withUnit(15, "min")} of ${withUnit(1, "h")} elapsed 25% · ${withUnit(45, "min")} remaining`,
    readyText: "Failover started.",
  },
  {
    sm: "ended",
    duration: `Completed in ${withUnit(1, "hour")}, ${withUnit(2, "minutes")}`,
    actions: ["Mark as Completed", "Post Update"],
    states: maintenanceStates("Sep 14, 4:00 PM", "5:02 PM"),
    window: `Sep 14, 4:00 PM – 5:00 PM UTC ${withUnit(1, "hour")}`,
    readyText: "Failover started.",
  },
  {
    sm: "overdue",
    duration: `Start overdue by ${withUnit(20, "minutes")}`,
    actions: [
      "Mark as Ongoing",
      "Change State",
      "Mark as Ended",
      "Post Update",
    ],
    states: maintenanceStates(),
    window: `Sep 14, 6:00 PM – 7:00 PM UTC ${withUnit(1, "hour")}`,
    readyText: "No upcoming reminders",
    overdueNotice: "Start overdue",
  },
  {
    sm: "overrun",
    duration: `Overrunning by ${withUnit(30, "minutes")}`,
    actions: ["Mark as Ended", "Change State", "Post Update"],
    states: maintenanceStates("Sep 14, 4:50 PM"),
    // By how much it overran stands beside the clock; the bar is full, and red.
    window: `Sep 14, 4:50 PM – 5:50 PM UTC ${withUnit(1, "h")} ${withUnit(30, "min")} of ${withUnit(1, "h")} elapsed`,
    readyText: "Failover started.",
    overdueNotice: "Overrunning",
  },
];

test.describe("alert affected resources", () => {
  /*
   * The card is where the page says what an alert is about, the monitor that
   * raised it before anything else (#22021). Until then the header named the
   * monitor, and the card left it out when something else was linked
   * (#13644): the one thing every alert has was not in the list of what it
   * affects.
   */
  test("the card lists the monitor the alert was raised on, then the service it is about", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE);

    const resources: Locator = card(page, "Affected Resources");
    expect(await resourceHeadings(page)).toEqual(["Monitors 1", "Services 1"]);
    await expect(
      resources.getByText("Payment webhook error rate", { exact: true }),
    ).toBeVisible();
    await expect(
      resources.getByText("payments-webhooks", { exact: true }),
    ).toBeVisible();
    await expect(resources.getByText("No resources affected.")).toHaveCount(0);

    // And only there: neither the header nor the details say it again.
    for (const elsewhere of [hero(page), card(page, ALERT_PAGE.detailsCard)]) {
      await expect(
        elsewhere.getByText("Payment webhook error rate", { exact: true }),
      ).toHaveCount(0);
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * Affected Resources card
 * ---------------------------------------------------------------------------
 *
 * Each category used to be a card of its own - bordered, shadowed, with a
 * coloured bar across its top - inside the page's "Affected Resources" card,
 * so the right column read as cards nested in a card. The categories are now
 * sections of the one card: a tinted icon, the label and its count, then the
 * resources indented under the label, split by hairlines. Every row is one
 * link (the resource's link stretched over the row).
 */

interface ResourcesCase {
  eventPage: EventPage;
  headings: ReadonlyArray<string>;
  summary: string;
  rows: number;
}

const RESOURCES_CASES: ReadonlyArray<ResourcesCase> = [
  {
    eventPage: INCIDENT_PAGE,
    headings: ["Monitors 2", "Services 2"],
    summary: "4 resources across 2 categories",
    rows: 4,
  },
  {
    // The monitor that raised it, then its service.
    eventPage: ALERT_PAGE,
    headings: ["Monitors 1", "Services 1"],
    summary: "2 resources across 2 categories",
    rows: 2,
  },
  {
    eventPage: SCHEDULED_MAINTENANCE_PAGE,
    headings: ["Monitors 2", "Services 2"],
    summary: "4 resources across 2 categories",
    rows: 4,
  },
];

// ?resources=many attaches Incident #1042 to five categories.
const MANY_RESOURCES_HEADINGS: ReadonlyArray<string> = [
  "Monitors 6",
  "Hosts 2",
  "Kubernetes Clusters 1",
  "Services 3",
  "SLOs 1",
];
const MANY_RESOURCES_READY: ReadonlyArray<string> = ["13 resources"];
const LONG_MONITOR_NAME: string =
  "Checkout web journey (synthetic) from eu-west-1 and us-east-1";

const SLO_HINT: string =
  "SLOs are linked automatically when their burn rate rules fire.";

function resourcesCard(page: Page): Locator {
  return card(page, "Affected Resources");
}

function resourceSections(page: Page): Locator {
  return resourcesCard(page).getByTestId("affected-resource-category");
}

function resourceRows(page: Page): Locator {
  return resourcesCard(page).getByRole("listitem");
}

// The display's root: the summary and the grid of sections.
function resourcesBody(page: Page): Locator {
  return resourcesCard(page)
    .getByTestId("affected-resources-grid")
    .locator("xpath=..");
}

async function resourceHeadings(page: Page): Promise<Array<string>> {
  return resourcesCard(page)
    .getByRole("heading", { level: 3 })
    .evaluateAll((headings: Array<Element>): Array<string> => {
      return headings.map((heading: Element): string => {
        return (heading.textContent || "").replace(/\s+/g, " ").trim();
      });
    });
}

/*
 * What would make something inside the card a card of its own: a shadow, a
 * border (other than the hairline above each section but the first) or a
 * white fill. Read from computed styles, so a class that sneaks it back in
 * any other way is caught too.
 */
async function nestedCardChrome(root: Locator): Promise<Array<string>> {
  return root.evaluate((element: Element): Array<string> => {
    const findings: Array<string> = [];
    const sections: Array<Element> = Array.from(
      element.querySelectorAll("[data-testid='affected-resource-category']"),
    );

    for (const node of [
      element,
      ...Array.from(element.querySelectorAll("*")),
    ]) {
      const style: CSSStyleDeclaration = getComputedStyle(node);
      const name: string = `${node.tagName.toLowerCase()}${
        node.getAttribute("data-testid")
          ? `[${node.getAttribute("data-testid")}]`
          : ""
      } "${(node.textContent || "").trim().slice(0, 24)}"`;

      if (style.boxShadow !== "none") {
        findings.push(`${name}: box-shadow ${style.boxShadow}`);
      }

      for (const side of ["top", "right", "bottom", "left"]) {
        const width: string = style.getPropertyValue(`border-${side}-width`);

        if (width === "0px") {
          continue;
        }

        if (side === "top" && sections.indexOf(node) > 0 && width === "1px") {
          continue;
        }

        findings.push(`${name}: border-${side} ${width}`);
      }

      if (style.backgroundColor === "rgb(255, 255, 255)") {
        findings.push(`${name}: white fill`);
      }
    }

    return findings;
  });
}

async function computed(
  locator: Locator,
  property: string,
  pseudo?: string,
): Promise<string> {
  return locator.evaluate(
    (
      element: Element,
      args: { property: string; pseudo: string | undefined },
    ): string => {
      return getComputedStyle(element, args.pseudo || null).getPropertyValue(
        args.property,
      );
    },
    { property, pseudo },
  );
}

async function expectStubPage(
  page: Page,
  pageKey: string,
  pathname: string,
): Promise<void> {
  const stub: Locator = page.getByTestId("stub-page");
  await expect(stub).toHaveAttribute("data-page", pageKey);
  await expect(stub).toHaveText(pathname);
  expect(new URL(page.url()).pathname).toBe(pathname);
}

test.describe("affected resources card", () => {
  for (const resourcesCase of RESOURCES_CASES) {
    const eventPage: EventPage = resourcesCase.eventPage;

    test(`${eventPage.name} lists resources as sections of its card, not cards inside it`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      await page.mouse.move(0, 0);

      const resources: Locator = resourcesCard(page);
      const summary: Locator = resources.getByTestId(
        "affected-resources-summary",
      );
      expect(await resourceHeadings(page)).toEqual(resourcesCase.headings);
      await expect(summary).toHaveText(resourcesCase.summary);
      await expect(resourceRows(page)).toHaveCount(resourcesCase.rows);

      // Nothing inside the card is boxed: no shadow, border or white fill.
      expect(await nestedCardChrome(resourcesBody(page))).toEqual([]);

      // The page's card is the one card, and it still draws as one.
      const cardSurface: Locator = resources.locator(":scope > div").first();
      expect(await computed(cardSurface, "box-shadow")).not.toBe("none");
      expect(await computed(cardSurface, "border-top-width")).toBe("1px");

      /*
       * The sections span the card's body evenly. The maintenance card once
       * used the default detail style, whose -mx-3 row at full width ended
       * the display 24px short of the card's right edge.
       */
      const [surfaceBox, gridBox] = (await documentBoxes(page, [
        cardSurface,
        resources.getByTestId("affected-resources-grid"),
      ])) as [Box, Box];
      const leftInset: number = gridBox.x - surfaceBox.x;
      const rightInset: number =
        surfaceBox.x + surfaceBox.width - (gridBox.x + gridBox.width);
      expect(Math.abs(leftInset - rightInset)).toBeLessThanOrEqual(1);

      // Hovering the body washes nothing between it and the card in grey.
      await summary.hover();
      expect(
        await resourcesBody(page).evaluate(
          (element: Element): Array<string> => {
            const washed: Array<string> = [];
            for (
              let node: Element | null = element;
              node &&
              node.parentElement?.getAttribute("data-testid") !== "card";
              node = node.parentElement
            ) {
              const background: string = getComputedStyle(node).backgroundColor;
              if (background !== "rgba(0, 0, 0, 0)") {
                washed.push(`${node.className}: ${background}`);
              }
            }
            return washed;
          },
        ),
      ).toEqual([]);
      await page.mouse.move(0, 0);

      // A hairline between the sections, none above the first.
      const sections: Locator = resourceSections(page);
      await expect(sections).toHaveCount(resourcesCase.headings.length);
      expect(await computed(sections.nth(0), "border-top-width")).toBe("0px");
      expect(await computed(sections.nth(1), "border-top-width")).toBe("1px");
      expect(await computed(sections.nth(1), "border-top-color")).toBe(
        "rgb(243, 244, 246)",
      );
      for (const section of await sections.all()) {
        expect(await computed(section, "background-color")).toBe(
          "rgba(0, 0, 0, 0)",
        );
        expect(await computed(section, "border-top-left-radius")).toBe("0px");
      }

      await screenshotElement(
        resources,
        `${eventPage.name}-affected-resources`,
      );
    });
  }

  test("each resource lines up under its label, past a tinted icon, with the count beside the label", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const section: Locator = resourceSections(page).first();
    const heading: Locator = section.getByRole("heading", { level: 3 });
    const label: Locator = heading.getByText("Monitors", { exact: true });
    const count: Locator = section.getByTestId(
      "affected-resource-category-count",
    );
    const tile: Locator = section.locator(":scope > div > div").first();
    const firstItem: Locator = section
      .getByTestId("affected-resource-item")
      .first();

    const [labelBox, countBox, tileBox, itemBox, sectionBox] =
      (await documentBoxes(page, [label, count, tile, firstItem, section])) as [
        Box,
        Box,
        Box,
        Box,
        Box,
      ];

    // A 24px tinted tile at the section's left edge.
    expect(tileBox.width).toBeCloseTo(24, 0);
    expect(tileBox.height).toBeCloseTo(24, 0);
    expect(Math.abs(tileBox.x - sectionBox.x)).toBeLessThanOrEqual(1);
    expect(await computed(tile, "background-color")).toBe("rgb(239, 246, 255)");
    expect(await computed(tile.locator("svg"), "color")).toBe(
      "rgb(37, 99, 235)",
    );
    // The label starts past it, and the names start where the label does.
    expect(labelBox.x).toBeGreaterThan(tileBox.x + tileBox.width);
    expect(Math.abs(itemBox.x - labelBox.x)).toBeLessThanOrEqual(1);
    // The count follows the label rather than sitting at the far edge.
    const gap: number = countBox.x - (labelBox.x + labelBox.width);
    expect(gap).toBeGreaterThanOrEqual(4);
    expect(gap).toBeLessThanOrEqual(12);
    await expect(count).toHaveText("2");
    // Rows are a comfortable target.
    for (const row of await resourceRows(page).all()) {
      expect((await documentBox(row)).height).toBeGreaterThanOrEqual(32);
    }
  });

  test("a click anywhere on a row opens that resource, not only on its name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const clickRowEdge: (row: Locator) => Promise<void> = async (
      row: Locator,
    ): Promise<void> => {
      await row.scrollIntoViewIfNeeded();
      const [rowBox, nameBox] = (await wordBoxesInOneFrame([
        row,
        wordsOf(row),
      ])) as [FrameBox, FrameBox];
      const x: number = rowBox.width - 4;

      // The point clicked is past the end of the name.
      expect(rowBox.x + x).toBeGreaterThan(nameBox.x + nameBox.width + 8);
      await row.click({ position: { x, y: rowBox.height / 2 } });
    };

    const monitorRow: Locator = resourceRows(page).filter({
      hasText: "Checkout API p95 latency",
    });
    await expect(monitorRow.getByRole("link")).toHaveAttribute(
      "href",
      `${DASHBOARD}/monitors/${uuid("70000000", 1)}`,
    );
    await clickRowEdge(monitorRow);
    await expectStubPage(
      page,
      "MONITOR_VIEW",
      `${DASHBOARD}/monitors/${uuid("70000000", 1)}`,
    );

    await page.goBack();
    await expectPageReady(page, INCIDENT_PAGE);

    const serviceRow: Locator = resourceRows(page).filter({
      hasText: "orders-db",
    });
    const serviceHref: string = (await serviceRow
      .getByRole("link")
      .getAttribute("href"))!;
    expect(serviceHref).toBe(`${DASHBOARD}/service/${uuid("75000000", 2)}`);
    await clickRowEdge(serviceRow);
    await expectStubPage(page, "SERVICE_VIEW", serviceHref);
  });

  test("hovering a row lights up the whole row and underlines its name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    await page.mouse.move(0, 0);

    const row: Locator = resourceRows(page).first();
    const link: Locator = row.getByRole("link");
    await row.scrollIntoViewIfNeeded();
    expect(await computed(row, "background-color")).toBe("rgba(0, 0, 0, 0)");
    expect(await computed(link, "text-decoration-line")).toBe("none");

    // Over the empty end of the row, well past the name.
    const rowBox: DOMRect = await row.evaluate((element: Element): DOMRect => {
      return element.getBoundingClientRect();
    });
    await page.mouse.move(
      rowBox.x + rowBox.width - 4,
      rowBox.y + rowBox.height / 2,
    );

    await expect
      .poll(async (): Promise<string> => {
        return computed(row, "background-color");
      })
      .toBe("rgb(249, 250, 251)");
    expect(await computed(link, "text-decoration-line")).toBe("underline");
    expect(await computed(link, "cursor")).toBe("pointer");
    // The pointer is over the link's stretched overlay, not dead space.
    expect(
      await page.evaluate(
        ({ x, y }: { x: number; y: number }): string | undefined => {
          return document
            .elementFromPoint(x, y)
            ?.closest("a")
            ?.textContent?.trim();
        },
        { x: rowBox.x + rowBox.width - 4, y: rowBox.y + rowBox.height / 2 },
      ),
    ).toBe("Checkout API p95 latency");
  });

  test("keyboard: Tab from Edit reaches each resource with a ring round its row, and Enter opens it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    await resourcesCard(page)
      .getByTestId("card-header-actions")
      .getByRole("button", { name: "Edit" })
      .focus();
    await page.keyboard.press("Tab");

    const firstLink: Locator = resourceRows(page).first().getByRole("link");
    await expect(firstLink).toBeFocused();
    // The ring is drawn by the stretched overlay, around the whole row.
    expect(await computed(firstLink, "box-shadow", "::after")).toContain(
      "rgb(99, 102, 241)",
    );
    expect(await computed(firstLink, "position", "::after")).toBe("absolute");
    // The link's own outline, which the truncation would clip, is off.
    expect(await computed(firstLink, "outline-color")).toBe("rgba(0, 0, 0, 0)");

    await page.keyboard.press("Tab");
    const secondLink: Locator = resourceRows(page).nth(1).getByRole("link");
    await expect(secondLink).toBeFocused();
    expect(await computed(firstLink, "box-shadow", "::after")).not.toContain(
      "rgb(99, 102, 241)",
    );

    await page.keyboard.press("Enter");
    await expectStubPage(
      page,
      "MONITOR_VIEW",
      `${DASHBOARD}/monitors/${uuid("70000000", 2)}`,
    );
  });

  test("?resources=many: five categories, and Show more opens the rest in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "resources=many",
      MANY_RESOURCES_READY,
    );

    const resources: Locator = resourcesCard(page);
    expect(await resourceHeadings(page)).toEqual(MANY_RESOURCES_HEADINGS);
    await expect(
      resources.getByTestId("affected-resources-summary"),
    ).toHaveText("13 resources across 5 categories");
    expect(await nestedCardChrome(resourcesBody(page))).toEqual([]);

    // No label is cut short in the sidebar, the longest included.
    const labels: Locator = resources
      .getByRole("heading", { level: 3 })
      .locator(":scope > span:first-child");
    await expect(labels).toHaveText([
      "Monitors",
      "Hosts",
      "Kubernetes Clusters",
      "Services",
      "SLOs",
    ]);
    for (const label of await labels.all()) {
      expect(await isOverflowing(label)).toBe(false);
    }

    const monitors: Locator = resources.getByRole("list", {
      name: "Monitors 6",
    });
    await expect(monitors.getByRole("listitem")).toHaveCount(4);
    // By what it controls, since its name changes when it is pressed.
    const listId: string = (await monitors.getAttribute("id"))!;
    const toggle: Locator = resources.locator(
      `button[aria-controls="${listId}"]`,
    );
    await expect(toggle).toHaveText("Show 2 more");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(resources.getByText("Cart API p99 latency")).toHaveCount(0);

    /*
     * A name wider than the sidebar goes on to a second line, whole, and the
     * row that holds it grows by that line and no more (#22021).
     */
    const longItem: Locator = resources.getByTitle(LONG_MONITOR_NAME);
    await expect(longItem).toBeVisible();
    expect(await isOverflowing(longItem)).toBe(false);
    const shortItem: Locator = resources.getByTitle("Checkout API p95 latency");
    const [shortName, longName] = (await documentBoxes(page, [
      shortItem,
      longItem,
    ])) as [Box, Box];
    expect(longName.height).toBeCloseTo(shortName.height * 2, 0);

    const hostsBefore: Box = await documentBox(
      resources.getByRole("list", { name: "Hosts 2" }),
    );

    await toggle.click();
    await expect(monitors.getByRole("listitem")).toHaveCount(6);
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(toggle).toHaveText("Show less");
    await expect(monitors.getByText("Cart API p99 latency")).toBeVisible();
    await expect(monitors.getByText("CDN edge eu-west")).toBeVisible();
    // In place: the sections below make room.
    const hostsAfter: Box = await documentBox(
      resources.getByRole("list", { name: "Hosts 2" }),
    );
    expect(hostsAfter.y).toBeGreaterThan(hostsBefore.y + 50);

    await page.mouse.move(0, 0);
    await screenshotElement(resources, "incident-affected-resources-many");

    await toggle.click();
    await expect(monitors.getByRole("listitem")).toHaveCount(4);
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toHaveText("Show 2 more");
    await expect(resources.getByText("Cart API p99 latency")).toHaveCount(0);
  });

  test("?resources=many: host, cluster and SLO rows open their own pages", async ({
    page,
  }: {
    page: Page;
  }) => {
    const targets: ReadonlyArray<[string, string, string]> = [
      ["checkout-api-7f9c", "HOST_VIEW", uuid("84000000", 1)],
      ["prod-eks-eu-west-1", "KUBERNETES_CLUSTER_VIEW", uuid("85000000", 1)],
      ["Checkout availability 99.9%", "SLO_VIEW", uuid("86000000", 1)],
    ];

    for (const [name, pageKey, id] of targets) {
      await openReady(
        page,
        INCIDENT_PAGE,
        "resources=many",
        MANY_RESOURCES_READY,
      );
      const link: Locator = resourceRows(page)
        .filter({ hasText: name })
        .getByRole("link");
      const href: string = (await link.getAttribute("href"))!;
      expect(href).toContain(id);
      await link.click();
      await expectStubPage(page, pageKey, href);
    }
  });

  test("?resources=many fits a 390px phone, expanded too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(
      page,
      INCIDENT_PAGE,
      "resources=many",
      MANY_RESOURCES_READY,
    );

    const resources: Locator = resourcesCard(page);
    await resources.scrollIntoViewIfNeeded();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await resources.getByRole("button", { name: "Show 2 more" }).click();
    await expect(resourceRows(page)).toHaveCount(13);
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    const rows: Array<Locator> = await resourceRows(page).all();
    const [cardBox, ...rowBoxes] = await documentBoxes(page, [
      resources,
      ...rows,
    ]);
    for (const rowBox of rowBoxes) {
      expect(rowBox.x + rowBox.width).toBeLessThanOrEqual(
        cardBox!.x + cardBox!.width,
      );
    }
    // The long name goes on to a second line, whole, and widens nothing.
    const longItem: Locator = resources.getByTitle(LONG_MONITOR_NAME);
    expect(await isOverflowing(longItem)).toBe(false);
    const [shortName, longName] = (await documentBoxes(page, [
      resources.getByTitle("Checkout API p95 latency"),
      longItem,
    ])) as [Box, Box];
    expect(longName.height).toBeCloseTo(shortName.height * 2, 0);
    await page.mouse.move(0, 0);
    await screenshotElement(resources, "incident-affected-resources-mobile");
  });

  test("?resources=none: the incident's empty state is open text that says SLOs are linked for it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "resources=none", [
      "No resources affected.",
    ]);

    const resources: Locator = resourcesCard(page);
    const empty: Locator = resources.getByTestId("affected-resources-empty");
    await expect(empty).toContainText("No resources affected.");
    await expect(empty).toContainText(SLO_HINT);
    await expect(resources.getByTestId("affected-resources-grid")).toHaveCount(
      0,
    );
    await expect(resources.getByRole("heading", { level: 3 })).toHaveCount(0);
    // No dashed, tinted box inside the card.
    expect(await nestedCardChrome(empty)).toEqual([]);
    expect(await computed(empty, "border-top-width")).toBe("0px");
    expect(await computed(empty, "background-color")).toBe("rgba(0, 0, 0, 0)");
    await screenshotElement(resources, "incident-affected-resources-empty");
  });

  test("?resources=none: scheduled maintenance never promises SLOs, which nothing links to it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "resources=none", [
      "Subscribers notified",
      "No resources affected.",
    ]);

    const empty: Locator = resourcesCard(page).getByTestId(
      "affected-resources-empty",
    );
    await expect(empty).toContainText("No resources affected.");
    await expect(empty).toContainText(
      "Attach monitors, hosts, clusters, or services",
    );
    await expect(empty).not.toContainText("SLOs");
  });

  const THEMES: ReadonlyArray<{
    theme: string;
    query: string;
    label: string;
    item: string;
    countFill: string;
    countText: string;
    divider: string;
    hover: string;
    tile: string;
  }> = [
    {
      theme: "light",
      query: "",
      label: "rgb(17, 24, 39)",
      item: "rgb(55, 65, 81)",
      countFill: "rgb(243, 244, 246)",
      countText: "rgb(75, 85, 99)",
      divider: "rgb(243, 244, 246)",
      hover: "rgb(249, 250, 251)",
      tile: "rgb(239, 246, 255)",
    },
    {
      /*
       * Theme.css: --ou-text-primary, --ou-text-secondary,
       * --ou-surface-tertiary, --ou-text-muted, --ou-border-subtle,
       * --ou-surface-secondary and blue-50's remap.
       */
      theme: "dark",
      query: "theme=dark",
      label: "rgb(248, 250, 252)",
      item: "rgb(226, 232, 240)",
      countFill: "rgb(39, 52, 73)",
      countText: "rgb(203, 213, 225)",
      divider: "rgb(51, 65, 85)",
      hover: "rgb(30, 41, 59)",
      tile: "rgba(30, 64, 175, 0.28)",
    },
  ];

  for (const colours of THEMES) {
    test(`${colours.theme} theme: labels, rows, counts, hairlines and hover use its palette`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, INCIDENT_PAGE, colours.query);
      await page.mouse.move(0, 0);

      const section: Locator = resourceSections(page).first();
      const row: Locator = resourceRows(page).first();
      const count: Locator = section.getByTestId(
        "affected-resource-category-count",
      );

      expect(
        await computed(section.getByText("Monitors", { exact: true }), "color"),
      ).toBe(colours.label);
      expect(await computed(row, "color")).toBe(colours.item);
      expect(await computed(count, "background-color")).toBe(colours.countFill);
      expect(await computed(count, "color")).toBe(colours.countText);
      expect(
        await computed(resourceSections(page).nth(1), "border-top-color"),
      ).toBe(colours.divider);
      expect(
        await computed(
          section.locator(":scope > div > div").first(),
          "background-color",
        ),
      ).toBe(colours.tile);

      await row.hover({ position: { x: 4, y: 4 } });
      await expect
        .poll(async (): Promise<string> => {
          return computed(row, "background-color");
        })
        .toBe(colours.hover);

      await page.mouse.move(0, 0);
      await screenshotElement(
        resourcesCard(page),
        `incident-affected-resources-${colours.theme}`,
      );
    });
  }
});

test.describe("scheduled maintenance overview", () => {
  for (const phase of MAINTENANCE_PHASES) {
    test(`?sm=${phase.sm} shows "${phase.duration.split(NO_BREAK_SPACE).join(" ")}", its actions and the window`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, SCHEDULED_MAINTENANCE_PAGE, `sm=${phase.sm}`, [
        "Subscribers notified",
        "Acme Internal Status",
        "4 resources",
        phase.readyText,
      ]);

      const header: Locator = hero(page);
      await expectHeroDuration(header, phase.duration);
      expect(await stripStates(page)).toEqual(phase.states);
      expect(await heroFacts(header)).toEqual([
        { label: "Maintenance window", value: phase.window },
        ...SCHEDULED_MAINTENANCE_PAGE.facts.slice(1),
      ]);

      const actions: Locator = page.getByRole("group", {
        name: "Event actions",
      });
      await expect(actions.getByRole("button")).toHaveCount(
        phase.actions.length,
      );
      for (const action of phase.actions) {
        await expect(
          actions.getByRole("button", { name: action, exact: true }),
        ).toBeVisible();
      }

      const notice: Locator = page.getByTestId(
        "scheduled-maintenance-overdue-notice",
      );
      if (phase.overdueNotice) {
        await expect(notice).toBeVisible();
        await expect(notice).toContainText(phase.overdueNotice);
        await expect(notice).toContainText(
          phase.sm === "overdue"
            ? "Planned to start at Sep 14, 2026, 6:00 PM UTC"
            : "Planned to end at Sep 14, 2026, 5:50 PM UTC",
        );
      } else {
        await expect(notice).toHaveCount(0);
      }

      await expect(card(page, "Scheduled Maintenance Feed")).toBeVisible();
      await expectNoErrorStates(page);
    });
  }

  test("the details card, feed and affected resources sit in their columns", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE);
    await expectRightColumn(page, SCHEDULED_MAINTENANCE_PAGE);

    const details: Locator = card(page, "Maintenance Details");
    await expect(
      details.getByRole("link", { name: "Acme Commerce Status" }),
    ).toHaveAttribute(
      "href",
      `${DASHBOARD}/status-pages/${uuid("74000000", 1)}`,
    );
    await expect(details).toContainText("1 Day before the event begins");
    await expect(details).toContainText("1 Hour before the event begins");
    await expect(details).toContainText("Notifications Sent");

    const feed: Locator = card(page, "Scheduled Maintenance Feed");
    await expect(feed.getByRole("listitem")).toHaveCount(3);
    await expect(feed).toContainText("Public note");
    await expectAbove(hero(page), feed, "the header before the feed");
  });

  test("Mark as Ongoing refreshes the event in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE);

    await watchForSkeleton(page);
    const actions: Locator = page.getByRole("group", { name: "Event actions" });
    await actions.getByRole("button", { name: "Mark as Ongoing" }).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Mark Scheduled Maintenance as Ongoing",
    });
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText("This updates the event timeline.");
    await expect(
      dialog.getByRole("checkbox", { name: "Notify Status Page Subscribers" }),
    ).toBeVisible();
    await expect(
      dialog.getByRole("button", { name: "Add a public note" }),
    ).toHaveAttribute("aria-expanded", "false");
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Mark as Ongoing", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    await expect(currentState(page)).toHaveText("Ongoing");
    await expect
      .poll(async (): Promise<string> => {
        return heroDuration(hero(page));
      })
      .toMatch(/^In progress for /);
    await expect(
      actions.getByRole("button", { name: "Mark as Ongoing" }),
    ).toHaveCount(0);
    const creates: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "ScheduledMaintenanceStateTimeline";
      },
    );
    expect(creates).toHaveLength(1);
    expect(await skeletonWasSeen(page)).toBe(false);
    await expectNoErrorStates(page);
  });

  test("?fail=resend shows the resend error inline", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "fail=resend", [
      "Acme Internal Status",
      "4 resources",
    ]);

    const details: Locator = card(page, "Maintenance Details");
    await details.getByRole("button", { name: "more details" }).click();
    await page
      .getByRole("dialog", { name: "Notification Status Details" })
      .getByRole("button", { name: "Retry" })
      .click();
    await expect(details.getByRole("alert")).toHaveText(
      "Could not resend notifications: Notifications cannot be resent while the email provider is rate limiting this project.",
    );
    expect((await fixture(page)).updates).toHaveLength(1);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Episodes
 * ---------------------------------------------------------------------------
 */

interface EpisodeCase {
  page: EventPage;
  /*
   * How the members card reads its rows: the episode's membership rows, then
   * the members they name, by id. A member's own incidentEpisodeId /
   * alertEpisodeId names only the latest episode it is in, so it is never
   * asked.
   */
  membershipModel: string;
  memberIdField: string;
  memberModel: string;
  episodeIdField: string;
  sortField: string;
  // Every member's id, in the order they joined the episode.
  memberIds: ReadonlyArray<string>;
  membersCard: string;
  count: string;
  viewAll: { name: string; href: string; stubPage: string };
  members: ReadonlyArray<{
    number: string;
    title: string;
    href: string;
    severity: string;
  }>;
}

const EPISODES: ReadonlyArray<EpisodeCase> = [
  {
    page: INCIDENT_EPISODE_PAGE,
    membershipModel: "IncidentEpisodeMember",
    memberIdField: "incidentId",
    memberModel: "Incident",
    episodeIdField: "incidentEpisodeId",
    sortField: "declaredAt",
    memberIds: [1038, 1040, 1041, 1042].map((number: number): string => {
      return uuid("20000000", number);
    }),
    membersCard: "Incidents in this episode",
    count: "4 incidents",
    viewAll: {
      name: "View all incidents",
      href: `${INCIDENT_EPISODE_PATH}/incidents`,
      stubPage: "INCIDENT_EPISODE_VIEW_INCIDENTS",
    },
    members: [
      {
        number: "#1042",
        title: "Checkout API p95 latency above 2s",
        href: incidentPath(1042),
        severity: "SEV-2",
      },
      {
        number: "#1041",
        title: "Checkout synthetic check failing in eu-west-1",
        href: incidentPath(1041),
        severity: "SEV-2",
      },
      {
        number: "#1040",
        title: "Orders DB connection pool saturated",
        href: incidentPath(1040),
        severity: "SEV-2",
      },
      {
        // Also in a later episode, which its own incidentEpisodeId names.
        number: "#1038",
        title: "Cart service 5xx rate above 2%",
        href: incidentPath(1038),
        severity: "SEV-3",
      },
    ],
  },
  {
    page: ALERT_EPISODE_PAGE,
    membershipModel: "AlertEpisodeMember",
    memberIdField: "alertId",
    memberModel: "Alert",
    episodeIdField: "alertEpisodeId",
    sortField: "createdAt",
    memberIds: [305, 307, 309, 310, 311].map((number: number): string => {
      return uuid("30000000", number);
    }),
    membersCard: "Alerts in this episode",
    count: "5 alerts",
    viewAll: {
      name: "View all alerts",
      href: `${ALERT_EPISODE_PATH}/alerts`,
      stubPage: "ALERT_EPISODE_VIEW_ALERTS",
    },
    members: [
      {
        number: "#311",
        title: "Payment webhook 5xx rate above 5%",
        href: alertPath(311),
        severity: "High",
      },
      {
        number: "#310",
        title: "Payment provider callback retries above 50/min",
        href: alertPath(310),
        severity: "High",
      },
      {
        number: "#309",
        title: "Refund callback queue backlog above 500",
        href: alertPath(309),
        severity: "Low",
      },
      {
        number: "#307",
        title: "Payment webhook 5xx rate above 2%",
        href: alertPath(307),
        severity: "Low",
      },
      {
        // Also in a later episode, which its own alertEpisodeId names.
        number: "#305",
        title: "Payment webhook latency above 3s",
        href: alertPath(305),
        severity: "Low",
      },
    ],
  },
];

test.describe("episode overviews", () => {
  for (const episode of EPISODES) {
    const eventPage: EventPage = episode.page;
    const noun: string =
      eventPage === INCIDENT_EPISODE_PAGE ? "incident" : "alert";
    const postUpdateAction: string =
      eventPage === INCIDENT_EPISODE_PAGE ? "Post Update" : "Add Note";
    /*
     * An alert episode's header escalates its alerts into one incident
     * (#13428) whatever state it is in, as an alert's header does: after
     * its state actions, before Add Note.
     */
    const declareIncident: Array<string> =
      eventPage === ALERT_EPISODE_PAGE ? [DECLARE_INCIDENT] : [];

    test(`${eventPage.name} hero: its way through the states, its actions and its facts`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      await expectHero(page, eventPage);
      await expect(
        page.getByRole("group", { name: "Event actions" }).getByRole("button"),
      ).toHaveText([...declareIncident, postUpdateAction]);
      await expectAbove(
        hero(page),
        whatHappenedCard(page),
        "hero before What happened",
      );
    });

    test(`${eventPage.name} members card previews the newest ${noun}s`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);

      const members: Locator = card(
        page,
        new RegExp(`^${episode.membersCard}`),
      );
      await expect(members.getByTestId("episode-members-count")).toHaveText(
        episode.count,
      );
      const rows: Locator = members.getByTestId("episode-member-row");
      await expect(rows).toHaveCount(episode.members.length);
      for (const [index, member] of episode.members.entries()) {
        const row: Locator = rows.nth(index);
        await expect(row.getByTestId("episode-member-number")).toHaveText(
          member.number,
        );
        const link: Locator = row.getByRole("link", {
          name: member.title,
          exact: true,
        });
        await expect(link).toHaveAttribute("href", member.href);
        await expect(link).toHaveAttribute("title", member.title);
        await expect(row.getByTestId("episode-member-state")).toHaveText(
          "Resolved",
        );
        await expect(row.getByTestId("episode-member-state")).toHaveAttribute(
          "title",
          "State: Resolved",
        );
        await expect(row.getByTestId("episode-member-severity")).toHaveText(
          member.severity,
        );
      }

      const viewAll: Locator = members.getByRole("link", {
        name: episode.viewAll.name,
      });
      await expect(viewAll).toHaveAttribute("href", episode.viewAll.href);
      await expectAbove(
        members,
        card(page, eventPage.feed),
        "members before feed",
      );

      const requests: Array<RecordedModelRequest> = (await fixture(page))
        .listRequests;

      // The episode's membership: the page's snapshot and the card each read it.
      const membershipReads: Array<RecordedModelRequest> = requests.filter(
        (request: RecordedModelRequest): boolean => {
          return request.modelName === episode.membershipModel;
        },
      );
      expect(membershipReads, "membership reads").toHaveLength(2);
      for (const read of membershipReads) {
        expect(Object.keys(read.query || {})).toEqual([episode.episodeIdField]);
        expect(JSON.stringify(read.query)).toContain(
          eventPage === INCIDENT_EPISODE_PAGE
            ? INCIDENT_EPISODE_ID
            : ALERT_EPISODE_ID,
        );
        expect(read.select).toEqual({ [episode.memberIdField]: true });
      }

      // Then the members it names, by id: newest first, up to eight.
      const list: RecordedModelRequest | undefined = requests.find(
        (request: RecordedModelRequest): boolean => {
          return (
            request.modelName === episode.memberModel && request.limit === 8
          );
        },
      );
      expect(list, "members preview request").toBeDefined();
      expect(list?.skip).toBe(0);
      expect(list?.sort).toEqual({ [episode.sortField]: "DESC" });
      expect(list?.query).toEqual({
        _id: { _type: "Includes", value: episode.memberIds },
      });

      // The telemetry snapshot's first member comes from the same membership.
      const firstMember: RecordedModelRequest | undefined = requests.find(
        (request: RecordedModelRequest): boolean => {
          return (
            request.modelName === episode.memberModel && request.limit === 1
          );
        },
      );
      expect(firstMember, "first member request").toBeDefined();
      expect(firstMember?.sort).toEqual({ [episode.sortField]: "ASC" });
      expect(firstMember?.query).toEqual({
        _id: { _type: "Includes", value: episode.memberIds },
      });

      // No read asks for members by their own episode link.
      for (const request of requests) {
        if (request.modelName === episode.memberModel) {
          expect(Object.keys(request.query || {})).not.toContain(
            episode.episodeIdField,
          );
        }
      }

      await viewAll.click();
      await expect(page.getByTestId("stub-page")).toHaveAttribute(
        "data-page",
        episode.viewAll.stubPage,
      );
    });

    test(`${eventPage.name} details card and right column`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);
      await expectRightColumn(page, eventPage);
      const details: Locator = card(page, "Episode Details");
      await expect(details).toContainText(
        eventPage === INCIDENT_EPISODE_PAGE
          ? "Checkout incidents within 30 minutes"
          : "Payments webhook alerts",
      );
      /*
       * The episode's ID is no longer a full-width pill among the fields: it
       * is the card's ID line, the whole ID in its text and one click from
       * the clipboard.
       */
      await expect(
        details.getByRole("button", { name: /^[0-9a-f-]{36}$/ }),
      ).toHaveCount(0);
      await expect(details.getByTestId("detail-id-value")).toHaveText(
        eventPage === INCIDENT_EPISODE_PAGE
          ? INCIDENT_EPISODE_ID
          : ALERT_EPISODE_ID,
      );
    });

    test(`${eventPage.name} ?state=ongoing resolves from the hero in place`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage, "state=ongoing");

      const actions: Locator = page.getByRole("group", {
        name: "Event actions",
      });
      await expect(actions.getByRole("button")).toHaveText([
        "Resolve",
        ...declareIncident,
        postUpdateAction,
      ]);
      await expect(page.locator("#episode-resolve-btn")).toBeVisible();
      await expect(currentState(page)).toHaveText("Acknowledged");
      await expectRenderedText(heroChips(page), eventPage.severity || "");

      await watchForSkeleton(page);
      await actions.getByRole("button", { name: "Resolve" }).click();
      const dialog: Locator = page.getByRole("dialog", {
        name: "Resolve Episode",
      });
      await expect(dialog).toBeVisible();
      await dialog
        .getByTestId("modal-footer")
        .getByRole("button", { name: "Resolve", exact: true })
        .click();
      await expect(dialog).toHaveCount(0);

      await expect(actions.getByRole("button")).toHaveText([
        ...declareIncident,
        postUpdateAction,
      ]);
      await expect(currentState(page)).toHaveText("Resolved");
      await expectRenderedText(heroChips(page), eventPage.severity || "");
      expect(await skeletonWasSeen(page)).toBe(false);
      await expect(
        card(page, new RegExp(`^${episode.membersCard}`)).getByTestId(
          "episode-member-row",
        ),
      ).toHaveCount(episode.members.length);
    });
  }

  test("?state=created episode offers Acknowledge, Resolve and Post Update, and acknowledges in one click", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_EPISODE_PAGE, "state=created");
    const actions: Locator = page.getByRole("group", { name: "Event actions" });
    await expect(actions.getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      "Post Update",
    ]);
    await expect(page.locator("#episode-acknowledge-btn")).toBeVisible();
    await actions.getByRole("button", { name: "Acknowledge" }).click();

    // 1-click Acknowledge: no confirmation dialog, toast offers "Add note".
    await expect(
      page.getByRole("dialog", { name: "Acknowledge Episode" }),
    ).toHaveCount(0);
    await expect(page.getByText("Episode acknowledged")).toBeVisible();
    await expect(
      page.getByRole("button", { name: "Add note", exact: true }),
    ).toBeVisible();
    await expect(actions.getByRole("button")).toHaveText([
      "Resolve",
      "Post Update",
    ]);
    expect(
      (await fixture(page)).creates.filter((entry: RecordedWrite) => {
        return entry.modelName === "IncidentEpisodeStateTimeline";
      }),
    ).toHaveLength(1);
  });

  test("the incident episode roles card lists its assignments", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_EPISODE_PAGE);
    const roles: Locator = card(page, "Episode Roles");
    await expect(roles).toContainText("Incident Commander");
    await expect(roles).toContainText("Maya Chen");
    await expect(roles).toContainText("Communications Lead");
    await expect(
      roles.getByRole("button", {
        name: "Reassign Incident Commander from Maya Chen",
      }),
    ).toBeVisible();
    await expectAbove(
      card(page, "Episode Details"),
      roles,
      "details before roles",
    );
  });

  test("a member row opens the incident", async ({ page }: { page: Page }) => {
    await openReady(page, INCIDENT_EPISODE_PAGE);
    await card(page, /^Incidents in this episode/)
      .getByRole("link", { name: "Orders DB connection pool saturated" })
      .click();
    await expect(page).toHaveURL(new RegExp(`${incidentPath(1040)}$`));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      "#1040 Orders DB connection pool saturated",
    );
  });
});

/*
 * ---------------------------------------------------------------------------
 * Notes from the feed
 * ---------------------------------------------------------------------------
 */

/*
 * A note is written at the top of its event's feed (#21625): one line there
 * opens, where it is, into the composer of the event's Notes page, with
 * templates, Draft with AI and who the note reaches. "Add Public Note"
 * beside the line and the header's button open it too, and nothing covers
 * the event meanwhile. What is written is kept in the browser until it is
 * posted or discarded (#21626).
 */
interface FeedNoteCase {
  eventPage: EventPage;
  visibility: "public" | "private";
  // Who reads it: a private note names its event (#7595).
  audienceHint: string;
  modelName: string;
  parentIdField: string;
  feedModelName: string;
  submitLabel: string;
}

const FEED_NOTES: ReadonlyArray<FeedNoteCase> = [
  {
    eventPage: INCIDENT_PAGE,
    visibility: "public",
    audienceHint: "Visible on your status page",
    modelName: "IncidentPublicNote",
    parentIdField: "incidentId",
    feedModelName: "IncidentFeed",
    submitLabel: "Post update",
  },
  {
    eventPage: INCIDENT_PAGE,
    visibility: "private",
    audienceHint: "Only people who can see this incident can read this",
    modelName: "IncidentInternalNote",
    parentIdField: "incidentId",
    feedModelName: "IncidentFeed",
    submitLabel: "Add note",
  },
  {
    eventPage: ALERT_PAGE,
    visibility: "private",
    audienceHint: "Only people who can see this alert can read this",
    modelName: "AlertInternalNote",
    parentIdField: "alertId",
    feedModelName: "AlertFeed",
    submitLabel: "Add note",
  },
  {
    eventPage: SCHEDULED_MAINTENANCE_PAGE,
    visibility: "public",
    audienceHint: "Visible on your status page",
    modelName: "ScheduledMaintenancePublicNote",
    parentIdField: "scheduledMaintenanceId",
    feedModelName: "ScheduledMaintenanceFeed",
    submitLabel: "Post update",
  },
  {
    eventPage: INCIDENT_EPISODE_PAGE,
    visibility: "public",
    audienceHint: "Visible on your status page",
    modelName: "IncidentEpisodePublicNote",
    parentIdField: "incidentEpisodeId",
    feedModelName: "IncidentEpisodeFeed",
    submitLabel: "Post update",
  },
  {
    eventPage: ALERT_EPISODE_PAGE,
    visibility: "private",
    audienceHint: "Only people who can see this episode can read this",
    modelName: "AlertEpisodeInternalNote",
    parentIdField: "alertEpisodeId",
    feedModelName: "AlertEpisodeFeed",
    submitLabel: "Add note",
  },
];

const INCIDENT_PUBLIC_NOTE: FeedNoteCase = FEED_NOTES[0]!;
const INCIDENT_PRIVATE_NOTE: FeedNoteCase = FEED_NOTES[1]!;

// The line at the top of a feed, which opens a private note.
function noteLine(page: Page, feed: string): Locator {
  return card(page, feed)
    .getByTestId("note-composer-prompt")
    .getByRole("button")
    .first();
}

function noteComposer(page: Page, feed: string): Locator {
  return card(page, feed).getByTestId("note-composer");
}

function noteEditor(composer: Locator): Locator {
  return composer.locator('[contenteditable="true"]');
}

// Opens a kind of note from the top of its event's feed.
async function openFeedNote(
  page: Page,
  noteCase: FeedNoteCase,
): Promise<Locator> {
  const feed: string = noteCase.eventPage.feed;

  if (noteCase.visibility === "public") {
    await card(page, feed).getByTestId("feed-add-public-note").click();
  } else {
    await noteLine(page, feed).click();
  }

  const composer: Locator = noteComposer(page, feed);
  await expect(composer).toBeVisible();
  return composer;
}

async function feedReads(page: Page, modelName: string): Promise<number> {
  return (await fixture(page)).listRequests.filter(
    (request: RecordedModelRequest): boolean => {
      return request.modelName === modelName;
    },
  ).length;
}

async function notesPosted(
  page: Page,
  modelName: string,
): Promise<Array<RecordedWrite>> {
  return (await fixture(page)).creates.filter(
    (write: RecordedWrite): boolean => {
      return write.modelName === modelName;
    },
  );
}

// The notes this browser keeps, as they are in its storage.
async function keptDrafts(page: Page): Promise<Array<string>> {
  return page.evaluate((): Array<string> => {
    return Object.keys(window.localStorage).filter((key: string): boolean => {
      return key.startsWith("oneuptime:event-note-draft:");
    });
  });
}

// All of it in the window, under the app's header and the event's own bar.
async function expectWholeInWindow(
  page: Page,
  element: Locator,
): Promise<void> {
  await expect
    .poll(async (): Promise<boolean> => {
      const box: Box | null = await element.boundingBox();
      const height: number = page.viewportSize()!.height;
      return Boolean(box && box.y >= 0 && box.y + box.height <= height);
    })
    .toBe(true);
}

test.describe("notes from the feed", () => {
  for (const noteCase of FEED_NOTES) {
    test(`${noteCase.eventPage.name}: a ${noteCase.visibility} note is written at the top of the feed, in the Notes page's composer`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, noteCase.eventPage);
      const readsBefore: number = await feedReads(page, noteCase.feedModelName);

      const composer: Locator = await openFeedNote(page, noteCase);
      const submit: Locator = composer.getByTestId("note-submit");

      // In the page: no dialog, no wizard, and the event stays in sight.
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await expect(composer).toContainText(noteCase.audienceHint);
      await expect(composer.getByTestId("note-posted-at-input")).toHaveCount(0);
      await expect(submit).toContainText(noteCase.submitLabel);
      await expect(submit).toBeDisabled();

      // The cursor is in the note.
      await expect(noteEditor(composer)).toBeFocused();
      await page.keyboard.type("Rolled back the deploy; watching p95.");
      await expect(composer.getByTestId("note-draft-saved")).toHaveText(
        "Draft saved",
      );
      expect(await keptDrafts(page)).toHaveLength(1);
      await expect(submit).toBeEnabled();
      await submit.click();

      // Posted, it folds to its line, which has the focus and no draft.
      await expect(composer).toHaveCount(0);
      const line: Locator = noteLine(page, noteCase.eventPage.feed);
      await expect(line).toBeFocused();
      await expect(line).toContainText("Write a private note…");
      expect(await keptDrafts(page)).toEqual([]);

      const posted: Array<RecordedWrite> = await notesPosted(
        page,
        noteCase.modelName,
      );
      expect(posted).toHaveLength(1);
      expect(posted[0]!.data!["note"]).toBe(
        "Rolled back the deploy; watching p95.",
      );
      expect(
        JSON.stringify(posted[0]!.data![noteCase.parentIdField]),
      ).toContain(noteCase.eventPage.recordId);

      if (noteCase.visibility === "public") {
        // Always sent, never left to the server; posted now.
        expect(
          typeof posted[0]!.data![
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated"
          ],
        ).toBe("boolean");
        expect(posted[0]!.data!["postedAt"]).toBeTruthy();
      } else {
        expect(
          posted[0]!.data![
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated"
          ],
        ).toBeUndefined();
      }

      // The feed reads itself again, in place.
      await expect
        .poll(async (): Promise<number> => {
          return feedReads(page, noteCase.feedModelName);
        })
        .toBeGreaterThan(readsBefore);
    });
  }

  test("the incident's public note says who it reaches and can be previewed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PUBLIC_NOTE);

    await expect(composer.getByTestId("note-notify-checkbox")).toBeVisible();
    await expect(
      composer.getByTestId("incident-public-note-audience"),
    ).toBeVisible();
    await expect(
      composer.getByTestId("incident-public-note-preview-notification"),
    ).toBeVisible();
    expect(
      (await apiRequestsTo(page, "/incident/subscriber-audience")).length,
    ).toBeGreaterThan(0);
  });

  /*
   * "This preview notification button is quite big. Can we please improve
   * the UI?" In the feed too, 'Preview' is a small link on the notify box's
   * line - grey, and saying why, until the note has text.
   */
  test("the incident's public note puts a small Preview link beside the notify box", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PUBLIC_NOTE);

    const line: Locator = composer.getByTestId("note-notify-line");
    const label: Locator = line.getByText("Notify status page subscribers", {
      exact: true,
    });
    const preview: Locator = composer.getByTestId(
      "incident-public-note-preview-notification",
    );

    await expect(preview).toBeVisible();
    await expect(preview).toHaveText("Preview");
    await expect(preview).toHaveAccessibleName("Preview notification");
    await expect(line).toContainText("Preview");

    // On the box's line, to the right of its label, a word wide.
    const [labelBox, previewBox] = (await boxesInOneFrame([
      label,
      preview,
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(
        labelBox.y +
          labelBox.height / 2 -
          (previewBox.y + previewBox.height / 2),
      ),
    ).toBeLessThanOrEqual(2);
    expect(previewBox.x).toBeGreaterThan(labelBox.x + labelBox.width);
    expect(previewBox.height).toBeLessThanOrEqual(24);
    expect(previewBox.width).toBeLessThan(100);

    // Nothing written yet: grey, still reachable, and it says why.
    await expect(preview).toHaveAttribute("aria-disabled", "true");
    await expect(preview).toHaveAccessibleDescription(
      "Write the note first to preview the email it sends.",
    );

    // Once there is a note, it is ready to open.
    await expect(noteEditor(composer)).toBeFocused();
    await page.keyboard.type("Rolled back the deploy.");
    await expect(preview).not.toHaveAttribute("aria-disabled", "true");
    await expect(preview).not.toHaveAttribute("aria-describedby");

    // Nothing was asked of the preview API: it is only asked when pressed.
    expect(
      (await fixture(page)).apiRequests.filter(
        (request: RecordedApiRequest): boolean => {
          return request.url.includes("/subscriber-notification-preview/");
        },
      ),
    ).toEqual([]);
  });

  test("the template menu opens whole, over everything, and inside the window", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);

    await composer.getByTestId("note-template-menu-button").click();
    const menu: Locator = page.getByTestId("note-template-menu");
    await expect(menu).toBeVisible();
    await expect(menu).toContainText("No note templates yet");

    // Inside the window, top to bottom: nothing of it is cut off.
    const edges: { top: number; bottom: number; windowHeight: number } =
      await menu.evaluate(
        (
          element: Element,
        ): { top: number; bottom: number; windowHeight: number } => {
          const rect: DOMRect = element.getBoundingClientRect();
          return {
            top: rect.top,
            bottom: rect.bottom,
            windowHeight: window.innerHeight,
          };
        },
      );
    expect(edges.top).toBeGreaterThanOrEqual(0);
    expect(edges.bottom).toBeLessThanOrEqual(edges.windowHeight);

    // Nothing of the page paints over it.
    const isOnTop: boolean = await menu.evaluate(
      (element: Element): boolean => {
        const rect: DOMRect = element.getBoundingClientRect();
        const hit: Element | null = document.elementFromPoint(
          rect.left + rect.width / 2,
          rect.top + rect.height / 2,
        );
        return Boolean(hit && element.contains(hit));
      },
    );
    expect(isOnTop).toBe(true);

    // Escape puts the menu away and leaves the note being written.
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await expect(composer).toBeVisible();
  });

  test("Post Update opens a public note at the top of the feed and brings it into view, from another tab too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    await selectOverviewTab(page, "Telemetry & AI");

    await page.locator("#incident-post-update-btn").first().click();

    const composer: Locator = noteComposer(page, INCIDENT_PAGE.feed);
    await expect(
      page.getByRole("tab", { name: "Overview & Timeline", exact: true }),
    ).toHaveAttribute("aria-selected", "true");
    await expect(noteEditor(composer)).toBeFocused();
    await expect(composer.getByTestId("note-audience-public")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await expectWholeInWindow(page, composer);
    await expect(page.getByRole("dialog")).toHaveCount(0);
  });

  test("an alert's Add Note and its key open the private note, and the keys shown on the button post it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE);

    // An alert has private notes only: nothing to choose.
    await expect(
      card(page, ALERT_PAGE.feed).getByTestId("feed-add-public-note"),
    ).toHaveCount(0);

    await page.locator("#alert-post-update-btn").first().click();
    const composer: Locator = noteComposer(page, ALERT_PAGE.feed);
    await expect(noteEditor(composer)).toBeFocused();
    await expect(composer.getByTestId("note-audience-switch")).toHaveCount(0);
    await expectWholeInWindow(page, composer);

    // Escape with nothing written folds it, and its line has the focus.
    await page.keyboard.press("Escape");
    await expect(composer).toHaveCount(0);
    await expect(noteLine(page, ALERT_PAGE.feed)).toBeFocused();

    // U, anywhere on the page.
    await page.keyboard.press("u");
    await expect(noteEditor(composer)).toBeFocused();
    await page.keyboard.type("Provider confirmed the outage.");
    await expect(composer.getByTestId("note-submit")).toContainText("Ctrl");
    await page.keyboard.press("Control+Enter");

    await expect(composer).toHaveCount(0);
    const posted: Array<RecordedWrite> = await notesPosted(
      page,
      "AlertInternalNote",
    );
    expect(posted).toHaveLength(1);
    expect(posted[0]!.data!["note"]).toBe("Provider confirmed the outage.");
  });

  test("a note that is not posted is kept: closed, and after the page is loaded again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);

    await page.keyboard.type("Half a **thought**.");
    await expect(composer.getByTestId("note-draft-saved")).toBeVisible();

    // Close asks nothing: the line shows the note, marked as a draft.
    await composer.getByTestId("note-composer-close").click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(composer).toHaveCount(0);
    const line: Locator = noteLine(page, INCIDENT_PAGE.feed);
    await expect(line).toBeFocused();
    await expect(line.getByTestId("note-draft-pill")).toHaveText("Draft");
    await expect(line).toContainText("Half a thought.");

    await page.reload();
    await expectPageReady(page, INCIDENT_PAGE, INCIDENT_PAGE.readyTexts);
    await expect(line.getByTestId("note-draft-pill")).toBeVisible();
    await expect(line).toContainText("Half a thought.");

    // Open, it goes on at the end of what was written.
    await line.click();
    await expect(noteEditor(composer)).toBeFocused();
    await page.keyboard.type(" And the rest.");
    await composer.getByTestId("note-submit").click();
    await expect(composer).toHaveCount(0);

    const posted: Array<RecordedWrite> = await notesPosted(
      page,
      "IncidentInternalNote",
    );
    expect(posted).toHaveLength(1);
    expect(posted[0]!.data!["note"]).toBe("Half a **thought**. And the rest.");
    expect(await keptDrafts(page)).toEqual([]);
  });

  test("only Discard draft throws a note away, after asking", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);

    // Nothing written, nothing to throw away.
    await expect(composer.getByTestId("note-draft-discard-button")).toHaveCount(
      0,
    );
    await page.keyboard.type("Half a thought.");
    await composer.getByTestId("note-draft-discard-button").click();

    const confirm: Locator = page.getByRole("dialog", {
      name: "Discard this draft?",
    });
    await expect(confirm).toBeVisible();
    await confirm.getByRole("button", { name: "Keep writing" }).click();
    await expect(confirm).toHaveCount(0);
    await expect(noteEditor(composer)).toContainText("Half a thought.");
    expect(await keptDrafts(page)).toHaveLength(1);

    await composer.getByTestId("note-draft-discard-button").click();
    await confirm.getByRole("button", { name: "Discard draft" }).click();
    await expect(confirm).toHaveCount(0);
    await expect(composer).toHaveCount(0);
    await expect(noteLine(page, INCIDENT_PAGE.feed)).toContainText(
      "Write a private note…",
    );
    expect(await keptDrafts(page)).toEqual([]);
    expect(await notesPosted(page, "IncidentInternalNote")).toHaveLength(0);
  });

  test("a note becomes the other kind only by the switch in front of its writer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);
    await page.keyboard.type("Database failover in progress.");

    await composer.getByTestId("note-audience-public").click();
    await expect(composer.getByTestId("note-audience-hint")).toHaveText(
      "Visible on your status page",
    );
    await expect(noteEditor(composer)).toBeFocused();
    await expect(noteEditor(composer)).toContainText(
      "Database failover in progress.",
    );
    // It moved: there is no private copy left.
    expect(await keptDrafts(page)).toHaveLength(1);

    await composer.getByTestId("note-submit").click();
    await expect(composer).toHaveCount(0);
    expect(await notesPosted(page, "IncidentPublicNote")).toHaveLength(1);
    expect(await notesPosted(page, "IncidentInternalNote")).toHaveLength(0);
  });

  test("a private remark never turns up in a public note", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);
    await page.keyboard.type("Customer X is furious.");
    await composer.getByTestId("note-composer-close").click();

    // Post Update opens an empty public note, and says the other is there.
    await page.locator("#incident-post-update-btn").first().click();
    await expect(composer.getByTestId("note-audience-hint")).toHaveText(
      "Visible on your status page",
    );
    await expect(noteEditor(composer)).toHaveText("");
    await expect(composer.getByTestId("note-audience-private")).toContainText(
      "Draft",
    );
    await page.keyboard.type("We are investigating.");

    // Both are started now: the switch goes between them and moves neither.
    await composer.getByTestId("note-audience-private").click();
    await expect(noteEditor(composer)).toContainText("Customer X is furious.");
    await composer.getByTestId("note-audience-public").click();
    await expect(noteEditor(composer)).toContainText("We are investigating.");
    expect(await keptDrafts(page)).toHaveLength(2);

    await composer.getByTestId("note-submit").click();
    await expect(composer).toHaveCount(0);
    const posted: Array<RecordedWrite> = await notesPosted(
      page,
      "IncidentPublicNote",
    );
    expect(posted).toHaveLength(1);
    expect(posted[0]!.data!["note"]).toBe("We are investigating.");
    // The private one waits on the line.
    await expect(noteLine(page, INCIDENT_PAGE.feed)).toContainText(
      "Customer X is furious.",
    );
  });

  test("a second tab shows what the first one keeps", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const second: Page = await page.context().newPage();
    await second.clock.setFixedTime(NOW);
    await openReady(second, INCIDENT_PAGE);

    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);
    await page.keyboard.type("Paged the database team.");
    await expect(composer.getByTestId("note-draft-saved")).toBeVisible();

    const line: Locator = noteLine(second, INCIDENT_PAGE.feed);
    await expect(line).toContainText("Paged the database team.");

    // Posted in one, it is gone from the other.
    await composer.getByTestId("note-submit").click();
    await expect(composer).toHaveCount(0);
    await expect(line).toContainText("Write a private note…");
    await second.close();
  });

  test("a browser that keeps nothing does not say it did, and asks before the page is left", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.addInitScript(() => {
      const setItem: (key: string, value: string) => void =
        Storage.prototype.setItem;
      Storage.prototype.setItem = function (key: string, value: string): void {
        if (key.startsWith("oneuptime:event-note-draft:")) {
          throw new DOMException("Full", "QuotaExceededError");
        }
        setItem.call(this, key, value);
      };
    });
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);
    await page.keyboard.type("Held by this page alone.");
    await expect(
      composer.getByTestId("note-draft-discard-button"),
    ).toBeVisible();
    await expect(composer.getByTestId("note-draft-saved")).toHaveCount(0);

    // Folded and opened again it is still there: the page holds it.
    await composer.getByTestId("note-composer-close").click();
    await expect(noteLine(page, INCIDENT_PAGE.feed)).toContainText(
      "Held by this page alone.",
    );

    const leaving: Promise<Dialog> = page.waitForEvent("dialog");
    await page.close({ runBeforeUnload: true });
    const question: Dialog = await leaving;
    expect(question.type()).toBe("beforeunload");
    await question.dismiss();
  });

  test("someone who may not write incident notes has no composer, and Post Update says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Only the feed is waited for: an alert member does not see every card.
    await openReady(page, INCIDENT_PAGE, "role=alert-member", [
      "Rolling checkout-api back to 2026.09.14-1",
    ]);

    await expect(
      card(page, INCIDENT_PAGE.feed).getByTestId("note-composer-prompt"),
    ).toHaveCount(0);
    await expect(
      hero(page).locator("#incident-post-update-btn"),
    ).toBeDisabled();
    await hero(page)
      .getByTestId("incident-post-update-btn-disabled-wrapper")
      .hover();
    await expect(page.getByRole("tooltip")).toContainText(
      "You do not have permission to create this Incident Internal Note.",
    );
  });

  test.describe("on a phone", () => {
    test.use({ viewport: { width: 390, height: 844 } });

    for (const noteCase of [INCIDENT_PUBLIC_NOTE, INCIDENT_PRIVATE_NOTE]) {
      test(`the ${noteCase.visibility} note fits the screen, with every button of it`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await openReady(page, INCIDENT_PAGE);
        const composer: Locator = await openFeedNote(page, noteCase);
        await page.keyboard.type("We have rolled back the deploy.");
        await expect(composer.getByTestId("note-draft-saved")).toBeVisible();

        await expectNoSidewaysScroll(page, { tolerance: 1 });
        const parts: Array<string> = [
          "note-audience-private",
          "note-audience-public",
          "note-template-menu-button",
          "note-ai-button",
          "note-attach-button",
          "note-draft-discard-button",
          "note-composer-close",
          "note-submit",
        ];
        const [card, ...boxes] = (await documentBoxes(page, [
          composer,
          ...parts.map((part: string): Locator => {
            return composer.getByTestId(part);
          }),
        ])) as [Box, ...Array<Box>];
        expect(card.width).toBeLessThanOrEqual(390);

        for (const [index, box] of boxes.entries()) {
          const part: string = parts[index]!;
          expect({ part, left: box.x >= card.x }).toEqual({ part, left: true });
          expect({
            part,
            right: box.x + box.width <= card.x + card.width,
          }).toEqual({ part, right: true });
        }
      });
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * Navigation
 * ---------------------------------------------------------------------------
 */

test.describe("navigation", () => {
  test("a linked prior incident opens directly on the incident view route", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, incidentPath(1017));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      "#1017 Checkout API p95 latency above 2s",
    );
    // Said once: the card under the heading does not repeat it.
    await expect(stateStrip(page)).toBeVisible();
    await expect(hero(page)).not.toContainText("#1017");
    await expect(card(page, "Incident Feed")).toBeVisible();
    await expectNoErrorStates(page);
  });

  test("side menu targets land on fixture stub pages", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PATH);
    await sideMenu(page)
      .getByRole("link", { name: "Roles", exact: true })
      .click();
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "INCIDENT_VIEW_ROLES",
    );
    expect(new URL(page.url()).pathname).toBe(`${INCIDENT_PATH}/roles`);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Responsive
 * ---------------------------------------------------------------------------
 */

test.describe("responsive", () => {
  for (const eventPage of EVENT_PAGES) {
    test(`${eventPage.name} does not scroll sideways at 390px`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await openReady(page, eventPage);
      await expect(card(page, eventPage.feed)).toBeVisible();
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      // The strip is a list there: each state under the one before it.
      const steps: Locator = stateStrip(page).getByRole("listitem");
      const [first, second] = (await documentBoxes(page, [
        steps.nth(0),
        steps.nth(1),
      ])) as [Box, Box];
      expect(second.y).toBeGreaterThanOrEqual(first.y + first.height - 1);
      // Under the buttons, so the state is said in the top row too.
      await expect(hero(page).getByTestId("event-header-state")).toHaveText(
        eventPage.states.find((state: StripState): boolean => {
          return state.standing === "current";
        })!.name,
      );
      await screenshot(page, `${eventPage.name}-mobile`, { fullPage: false });
    });
  }

  test("expanded evidence rows fit a 390px screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openAiReady(page, INCIDENT_PAGE);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    for (const citationId of ["C1", "C3", "C7"]) {
      await expectRowsLoaded(await expandEvidence(page, citationId));
    }
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    /*
     * Phones draw the short "Evidence" so both tabs share one row. Both
     * labels are whole translated strings, never "Evidence" plus a hidden
     * " checked", so the short one is drawn from an attribute and kept out
     * of the name: a screen reader still hears the whole name, and the
     * count still follows it.
     */
    const evidenceTab: Locator = detailsTab(page, "Evidence");
    const activityTab: Locator = detailsTab(page, "Activity");
    await expect(evidenceTab).toHaveAccessibleName("Evidence checked 10");
    const shortLabel: Locator = evidenceTab.locator("[data-short-label]");
    await expect(shortLabel).toHaveAttribute("aria-hidden", "true");
    expect(
      await shortLabel.evaluate((element: Element): string => {
        return window.getComputedStyle(element, "::before").content;
      }),
      "the tab draws the short label",
    ).toBe('"Evidence"');
    const [shortLabelBox, fullLabelBox, evidenceBox, activityBox] =
      (await documentBoxes(page, [
        shortLabel,
        evidenceTab.getByText("Evidence checked", { exact: true }),
        evidenceTab,
        activityTab,
      ])) as [Box, Box, Box, Box];
    expect(shortLabelBox.width, "the short label takes room").toBeGreaterThan(
      0,
    );
    expect(
      Math.max(fullLabelBox.width, fullLabelBox.height),
      "the whole name is for screen readers only",
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(evidenceBox.y - activityBox.y),
      "tabs share a row",
    ).toBeLessThanOrEqual(1);
    expect(activityBox.x).toBeGreaterThan(evidenceBox.x + evidenceBox.width);
  });

  /*
   * "Why are edit buttons not on the right?" Every card on the page - the
   * wide ones on the left, the narrow column on the right - keeps what it
   * offers at its header's right edge: on the title's line on a desktop, and
   * under the title, still at the right edge, only where the two do not fit
   * - after the title's description, which stays right under the title.
   * Never at the left or in the middle.
   */
  for (const eventPage of EVENT_PAGES) {
    for (const width of [1440, 1280, 390]) {
      test(`${eventPage.name} keeps every card's actions at the right edge at ${width}px`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 900 });
        await openReady(page, eventPage);

        const checkVisibleCards: () => Promise<number> =
          async (): Promise<number> => {
            const cards: Locator = page
              .getByTestId("card")
              .filter({ has: page.getByTestId("card-header-actions") })
              .filter({ has: page.getByTestId("card-details-heading") });
            const count: number = await cards.count();
            let checked: number = 0;

            for (let index: number = 0; index < count; index++) {
              const each: Locator = cards.nth(index);
              if (!(await each.isVisible())) {
                continue;
              }
              checked++;
              const name: string = (
                await each
                  .getByTestId("card-details-heading")
                  .first()
                  .innerText()
              ).trim();

              await expectHeaderActionsOnTheRight(
                each,
                `${name} at ${width}px`,
                width === 1440 ? { onTitleLine: true } : undefined,
              );
            }
            return checked;
          };

        let totalChecked: number = await checkVisibleCards();
        if (eventPage === INCIDENT_PAGE || eventPage === ALERT_PAGE) {
          await selectOverviewTab(page, "Runbooks");
          await expect(card(page, "Runbooks")).toBeVisible();
          totalChecked += await checkVisibleCards();
        }
        expect(totalChecked, "cards with actions").toBeGreaterThan(1);
        await expectNoSidewaysScroll(page, { tolerance: 1 });
      });
    }
  }

  /*
   * A card's title stands at the card's padding whatever its header holds:
   * What happened (Edit at the right of its title's line, as the wide
   * column's cards have it) opens the left column, and the first card of the
   * right one - Affected Resources on an incident or an alert, Episode
   * Details on an episode (Edit, centred on its title, as the narrow
   * column's stacked headers have it) - opens the right, side by side, and
   * their titles line up.
   */
  for (const [eventPage, rightTitle] of [
    [INCIDENT_PAGE, "Affected Resources"],
    [ALERT_PAGE, "Affected Resources"],
    [INCIDENT_EPISODE_PAGE, "Episode Details"],
    [ALERT_EPISODE_PAGE, "Episode Details"],
  ] as Array<[EventPage, string]>) {
    test(`${eventPage.name} lines up the titles of the two cards that open its columns at 1280px`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openReady(page, eventPage);

      const left: Locator = whatHappenedCard(page);
      const right: Locator = card(page, rightTitle).first();
      const [leftBox, rightBox, leftTitleBox, rightTitleBox, edit] =
        (await documentBoxes(page, [
          left,
          right,
          left.getByTestId("card-details-heading").first(),
          right.getByTestId("card-details-heading").first(),
          right.getByTestId("card-header-actions").first(),
        ])) as [Box, Box, Box, Box, Box];

      expect(rightBox.x, `${rightTitle} is beside it`).toBeGreaterThan(
        leftBox.x + leftBox.width,
      );
      expect(
        Math.abs(leftBox.y - rightBox.y),
        "the two cards start the row together",
      ).toBeLessThanOrEqual(1);
      expect(
        Math.abs(leftTitleBox.y - rightTitleBox.y),
        "their titles line up",
      ).toBeLessThanOrEqual(1);
      await expectHeaderActionsOnTheRight(left, "What happened's Edit", {
        onTitleLine: true,
      });
      expect(
        Math.abs(
          edit.y +
            edit.height / 2 -
            (rightTitleBox.y + rightTitleBox.height / 2),
        ),
        `${rightTitle}'s Edit is centred on its title`,
      ).toBeLessThanOrEqual(1);
    });
  }

  for (const eventPage of EVENT_PAGES) {
    test(`${eventPage.name} right column is not cramped at 1280px`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openReady(page, eventPage);
      const rightCards: Array<Locator> = eventPage.rightColumn.map(
        (heading: string): Locator => {
          return card(page, heading);
        },
      );
      const rightTitles: Array<Locator> = rightCards.map(
        (rightCard: Locator): Locator => {
          return rightCard.getByRole("heading", { level: 2 });
        },
      );
      const [feed, ...rightBoxes] = await documentBoxes(page, [
        card(page, eventPage.feed),
        ...rightCards,
        ...rightTitles,
      ]);
      for (
        let index: number = 0;
        index < eventPage.rightColumn.length;
        index++
      ) {
        const heading: string = eventPage.rightColumn[index]!;
        const box: Box = rightBoxes[index]!;
        const title: Box = rightBoxes[eventPage.rightColumn.length + index]!;
        expect(box.x, `${heading} is a column`).toBeGreaterThanOrEqual(
          feed!.x + feed!.width,
        );
        expect(title.width, `${heading} title width`).toBeGreaterThan(120);
      }
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Measurements
 * ---------------------------------------------------------------------------
 * "Someone who sets up 'Time to mitigate' opens an incident and finds it
 * nowhere." Each event's page lists the project's measurements for it, in a
 * card under its details: each one's name, what it measures, and what it
 * reads - a number, a clock still running, or why there is none. The
 * fixture works the values out with the real MeasurementEvaluator over its
 * own timelines (see Fixture.js, Measurements).
 */

interface MeasurementRow {
  name: string;
  summary: string;
  value: string;
  reason: string | null;
}

function measurementsCard(page: Page): Locator {
  return card(page, "Measurements");
}

async function measurementRows(page: Page): Promise<Array<MeasurementRow>> {
  return measurementsCard(page)
    .getByTestId("event-measurement")
    .evaluateAll((rows: Array<Element>): Array<MeasurementRow> => {
      return rows.map((row: Element): MeasurementRow => {
        const text: (testId: string) => string | null = (
          testId: string,
        ): string | null => {
          const element: Element | null = row.querySelector(
            `[data-testid="${testId}"]`,
          );
          return element ? (element as HTMLElement).innerText.trim() : null;
        };

        return {
          name: text("event-measurement-name") || "",
          // The arrow is spaced by its margins, which innerText leaves out.
          summary: (text("measurement-summary") || "")
            .replace("→", " → ")
            .replace(/\s+/g, " "),
          value: text("event-measurement-value") || "",
          reason: text("event-measurement-reason"),
        };
      });
    });
}

// The ready text each page's Measurements card adds: a measurement's name.
const MEASUREMENT_READY_TEXT: RegExp = /^(Time to|Maintenance duration)/;

async function measurementRequests(
  page: Page,
): Promise<Array<RecordedModelRequest>> {
  return (await fixture(page)).listRequests.filter(
    (request: RecordedModelRequest): boolean => {
      return request.modelName.includes("Measurement");
    },
  );
}

const INCIDENT_MEASUREMENTS: Array<MeasurementRow> = [
  {
    name: "Time to acknowledge",
    summary: "Declared → Acknowledged",
    value: withUnit(3, "minutes"),
    reason: null,
  },
  {
    name: "Time to mitigate",
    summary: "Declared → Mitigated",
    value: "Not measured",
    reason: "Mitigated was skipped",
  },
  {
    name: "Time to resolve",
    summary: "Declared → Resolved",
    value: withUnit(11, "minutes"),
    reason: null,
  },
  {
    name: "Time to postmortem",
    summary: "Resolved → Postmortem published",
    value: `Running for ${withUnit(8, "minutes")}`,
    reason: null,
  },
];

test.describe("measurements", () => {
  test("incident-overview lists the incident's measurements under its details, in their order", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    await expect(measurementsCard(page)).toBeVisible();
    await expect(measurementsCard(page)).toContainText(
      "Your team's measurements, worked out for this incident.",
    );
    // Kept off incident pages, and switched off: neither is shown.
    expect(await measurementRows(page)).toEqual(INCIDENT_MEASUREMENTS);

    // In the right-hand column, straight under the details card.
    const [details, measurements] = (await documentBoxes(page, [
      card(page, INCIDENT_PAGE.detailsCard),
      measurementsCard(page),
    ])) as [Box, Box];
    expect(Math.abs(measurements.x - details.x)).toBeLessThanOrEqual(1);
    expect(measurements.y).toBeGreaterThan(details.y + details.height - 1);
    await expectAbove(
      measurementsCard(page),
      card(page, "Incident Roles"),
      "measurements before roles",
    );
    // Out of the header.
    await expectAbove(
      hero(page),
      measurementsCard(page),
      "the header before measurements",
    );
    await expectNoErrorStates(page);
  });

  test("incident-overview asks for the measurements shown on incident pages, then this incident's values", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    await expect(measurementsCard(page)).toBeVisible();

    const requests: Array<RecordedModelRequest> =
      await measurementRequests(page);
    const definitions: RecordedModelRequest | undefined = requests.find(
      (request: RecordedModelRequest): boolean => {
        return request.modelName === "IncidentMeasurement";
      },
    );
    const values: RecordedModelRequest | undefined = requests.find(
      (request: RecordedModelRequest): boolean => {
        return request.modelName === "IncidentMeasurementValue";
      },
    );

    expect(definitions?.query).toEqual({
      isEnabled: true,
      showOnIncidentView: true,
    });
    expect(definitions?.sort).toEqual({ order: "ASC" });
    expect(JSON.stringify(values?.query)).toContain(INCIDENT_ID);
    expect(Object.keys(values?.query || {})).toEqual(["incidentId"]);

    /*
     * Read once. The AI report arriving refreshes the feed, not the
     * measurements: only a state change moves them. (A refresh is followed
     * by one more read three seconds later, so wait past that.)
     */
    await expect(
      hero(page).getByText(INCIDENT_TLDR, { exact: true }),
    ).toBeVisible({
      timeout: 30000,
    });
    await page.waitForTimeout(3500);
    expect(await measurementRequests(page)).toHaveLength(2);
  });

  test("alert-overview lists the alert's measurements, each in its own unit", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE);

    await expect(measurementsCard(page)).toContainText(
      "Your team's measurements, worked out for this alert.",
    );
    expect(await measurementRows(page)).toEqual([
      {
        name: "Time to acknowledge",
        summary: "Created → Acknowledged",
        value: withUnit(2, "minutes"),
        reason: null,
      },
      {
        // Pinned to minutes.
        name: "Time to resolve",
        summary: "Created → Resolved",
        value: withUnit(9, "minutes"),
        reason: null,
      },
    ]);
    // Under the details card; what the alert touched leads the column.
    await expectAbove(
      card(page, "Affected Resources"),
      card(page, ALERT_PAGE.detailsCard),
      "resources lead the right column",
    );
    await expectAbove(
      card(page, ALERT_PAGE.detailsCard),
      measurementsCard(page),
      "measurements under the details",
    );
  });

  const MAINTENANCE_CASES: Array<{
    sm: string;
    values: Array<string>;
  }> = [
    // Starts in two hours: no clock has started.
    {
      sm: "scheduled",
      values: ["Not started yet", "Not started yet", "Not started yet"],
    },
    // Still Scheduled 20 minutes after its start: running late.
    {
      sm: "overdue",
      values: [
        `Running for ${withUnit(20, "minutes")}`,
        "Not started yet",
        "Not started yet",
      ],
    },
    // Started on time, still Ongoing.
    {
      sm: "ongoing",
      values: [
        withUnit(0, "seconds"),
        "Not started yet",
        `Running for ${withUnit(15, "minutes")}`,
      ],
    },
    // Ended two minutes past its planned end.
    {
      sm: "ended",
      values: [
        withUnit(0, "seconds"),
        withUnit(2, "minutes"),
        `${withUnit(1, "hour")}, ${withUnit(2, "minutes")}`,
      ],
    },
  ];

  for (const maintenance of MAINTENANCE_CASES) {
    test(`scheduled-maintenance-overview ?sm=${maintenance.sm} reads its measurements`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(
        page,
        SCHEDULED_MAINTENANCE_PAGE,
        `sm=${maintenance.sm}`,
        ["Maintenance duration"],
      );

      const rows: Array<MeasurementRow> = await measurementRows(page);

      expect(
        rows.map((row: MeasurementRow): string => {
          return row.name;
        }),
      ).toEqual(["Start delay", "Overrun", "Maintenance duration"]);
      expect(
        rows.map((row: MeasurementRow): string => {
          return row.value;
        }),
      ).toEqual(maintenance.values);
      expect(rows[0]!.summary).toBe("Scheduled start → Started");
    });
  }

  test("?state=ongoing: clocks still running count from the declaration, and resolving turns them into numbers in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=ongoing");

    expect(await measurementRows(page)).toEqual([
      INCIDENT_MEASUREMENTS[0],
      {
        name: "Time to mitigate",
        summary: "Declared → Mitigated",
        value: `Running for ${withUnit(19, "minutes")}`,
        reason: null,
      },
      {
        name: "Time to resolve",
        summary: "Declared → Resolved",
        value: `Running for ${withUnit(19, "minutes")}`,
        reason: null,
      },
      {
        name: "Time to postmortem",
        summary: "Resolved → Postmortem published",
        value: "Not started yet",
        reason: null,
      },
    ]);

    const readsBefore: Array<RecordedModelRequest> =
      await measurementRequests(page);

    await watchForSkeleton(page);
    await page.locator("#incident-resolve-btn").click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Resolve Incident",
    });
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Resolve", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    await expect
      .poll(async (): Promise<Array<string>> => {
        return (await measurementRows(page)).map(
          (row: MeasurementRow): string => {
            return row.value;
          },
        );
      })
      .toEqual([
        withUnit(3, "minutes"),
        // The incident went straight to resolved.
        "Not measured",
        withUnit(19, "minutes"),
        "Running for less than a minute",
      ]);
    expect(await skeletonWasSeen(page)).toBe(false);

    /*
     * One read of the values, and only them: the fixture works them out as
     * the timeline entry is saved, so the first read already has values
     * newer than the ones on screen, and the card stops waiting. (It would
     * read again after 3 seconds otherwise: wait past that.)
     */
    await page.waitForTimeout(3500);

    const readsAfter: Array<RecordedModelRequest> = (
      await measurementRequests(page)
    ).slice(readsBefore.length);

    expect(
      readsAfter.map((request: RecordedModelRequest): string => {
        return request.modelName;
      }),
    ).toEqual(["IncidentMeasurementValue"]);
    await expectNoErrorStates(page);
  });

  test("?state=created: an incident nobody has answered yet runs every clock it has started", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=created");

    expect(
      (await measurementRows(page)).map((row: MeasurementRow): string => {
        return row.value;
      }),
    ).toEqual([
      `Running for ${withUnit(19, "minutes")}`,
      `Running for ${withUnit(19, "minutes")}`,
      `Running for ${withUnit(19, "minutes")}`,
      "Not started yet",
    ]);
  });

  test("?measurements=states: an end before its start is called out, and a measurement just changed is not worked out yet", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "measurements=states", [
      "Time to close",
    ]);

    const rows: Array<MeasurementRow> = await measurementRows(page);

    expect(rows.slice(0, 4)).toEqual(INCIDENT_MEASUREMENTS);
    expect(rows.slice(4)).toEqual([
      {
        name: "Time to impact",
        summary: "Declared → Impact started",
        value: "Ends before it starts",
        reason: "Impact Started At precedes Declared At by 3m",
      },
      {
        name: "Time to close",
        summary: "Declared → Resolved (last time)",
        value: "Not worked out yet",
        reason: "OneUptime works it out in the background.",
      },
    ]);

    // The one worth fixing is drawn as a warning, the rest as states.
    const values: Locator = measurementsCard(page).getByTestId(
      "event-measurement-value",
    );
    await expect(values.nth(4)).toHaveCSS("color", "rgb(180, 83, 9)");
    await expect(values.nth(5)).toHaveCSS("color", "rgb(107, 114, 128)");
  });

  for (const eventPage of [
    INCIDENT_PAGE,
    ALERT_PAGE,
    SCHEDULED_MAINTENANCE_PAGE,
  ]) {
    test(`${eventPage.name} ?measurements=none draws no card and reads no values`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(
        page,
        eventPage,
        "measurements=none",
        eventPage.readyTexts.filter((text: string): boolean => {
          return !MEASUREMENT_READY_TEXT.test(text);
        }),
      );
      await expect(card(page, eventPage.feed)).toBeVisible();

      await expect
        .poll(async (): Promise<number> => {
          return (await measurementRequests(page)).length;
        })
        .toBe(1);
      await expect(measurementsCard(page)).toHaveCount(0);
      await expect(page.getByTestId("event-measurements")).toHaveCount(0);
    });
  }

  test("the card reads well in the dark theme", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "theme=dark&measurements=states", [
      "Time to close",
    ]);

    const values: Locator = measurementsCard(page).getByTestId(
      "event-measurement-value",
    );

    // Light text on the dark card: neither the light theme's grey-900 nor its amber.
    for (const index of [0, 4, 5]) {
      const color: string = await values
        .nth(index)
        .evaluate((element: Element): string => {
          return getComputedStyle(element).color;
        });
      const channels: Array<number> = (color.match(/\d+/g) || [])
        .slice(0, 3)
        .map(Number);
      const brightness: number =
        (channels[0]! * 299 + channels[1]! * 587 + channels[2]! * 114) / 1000;
      expect(brightness, `value ${index} is light on dark`).toBeGreaterThan(
        120,
      );
    }

    await page.mouse.move(0, 0);
    await screenshotElement(
      measurementsCard(page),
      "incident-measurements-dark",
    );
  });

  test("a phone shows every measurement without sideways scrolling", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE);

    expect(await measurementRows(page)).toEqual(INCIDENT_MEASUREMENTS);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(
      measurementsCard(page),
      "incident-measurements-mobile",
    );
  });

  test("screenshot of the incident's measurements", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "measurements=states", [
      "Time to close",
    ]);
    await page.mouse.move(0, 0);
    await screenshotElement(measurementsCard(page), "incident-measurements");
  });
});

/*
 * ---------------------------------------------------------------------------
 * The feed, as a timeline
 * ---------------------------------------------------------------------------
 *
 * Datadog's timeline, which the maintainer pointed at: a date and a time on
 * every entry, never only "x days ago". Each day under a heading of its own
 * (with Today / Yesterday beside it and the zone the times are in), each
 * entry with the time it happened - a short "8 min. ago" only for the last
 * hour - and its icon on a rail. The clock is pinned at 18:20 UTC on Monday,
 * September 14, 2026, and the browser is in UTC.
 */

// Intl writes a narrow no-break space before AM/PM; read it as a space.
const WHITESPACE_RUN: RegExp = /\s+/g;

async function plainText(locator: Locator): Promise<string> {
  return ((await locator.innerText()) || "")
    .replace(WHITESPACE_RUN, " ")
    .trim();
}

function feedEntry(feed: Locator, text: string): Locator {
  return feed.getByTestId("feed-entry").filter({ hasText: text });
}

test.describe("the feed, as a timeline", () => {
  test("the day is a heading with its date, Today beside it, and the zone the times are in", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const feed: Locator = card(page, "Incident Feed");
    const day: Locator = feed.getByTestId("feed-day");

    await expect(day).toHaveCount(1);
    await expect(
      day.getByRole("heading", {
        level: 3,
        name: "Monday, September 14, 2026",
      }),
    ).toBeVisible();
    await expect(day.getByTestId("feed-day-relative")).toHaveText("Today");
    /*
     * The zone the dashboard reads every date in (OneUptimeDate's current
     * timezone): this browser's UTC, named as it is. moment-timezone's
     * guess, Africa/Abidjan, read GMT until #8475.
     */
    await expect(day.getByTestId("feed-day-zone")).toHaveText("UTC");
    // The day's section is named by its heading.
    await expect(
      feed.getByRole("region", { name: "Monday, September 14, 2026" }),
    ).toHaveCount(1);
  });

  test("every entry has the time it happened, newest first, and the last hour also says how long ago", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const feed: Locator = card(page, "Incident Feed");

    expect(
      await plainText(
        feedEntry(feed, "Rolling checkout-api back").getByTestId(
          "feed-entry-time",
        ),
      ),
    ).toBe("6:09 PM 11 min. ago");

    const times: Array<string> = [];
    for (const time of await feed.getByTestId("feed-entry-time").all()) {
      times.push(await plainText(time));
    }

    /*
     * 18:12 resolved, 18:09 note, 18:05 commander, 18:04 acknowledged,
     * 18:03 the AI report, 18:01 the on-call policy and, in the same minute,
     * the incident itself: its time is not said twice.
     */
    expect(times).toEqual([
      "6:12 PM 8 min. ago",
      "6:09 PM 11 min. ago",
      "6:05 PM 15 min. ago",
      "6:04 PM 16 min. ago",
      "6:03 PM 17 min. ago",
      "6:01 PM 19 min. ago",
      "",
    ]);

    // The time is a <time> with the instant it stands for.
    await expect(
      feedEntry(feed, "Rolling checkout-api back").locator("time"),
    ).toHaveAttribute("datetime", "2026-09-14T18:09:00.000Z");
  });

  /*
   * #5623's follow-up: the fixture wrote its dates in English on German
   * and Persian pages ("11 min. ago") - the Dashboard itself hands its
   * i18next to followLanguageForDates, and now the fixture does too, so a
   * page's relative times are its language's, as the reader sees them.
   */
  for (const language of [
    { code: "de", feed: "Vorfalls-Feed", ago: "vor 11 Min." },
    { code: "fa", feed: "فید حادثه", ago: "پیش" },
  ]) {
    test(`how long ago is said in the page's language (?lang=${language.code})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, INCIDENT_PATH, `lang=${language.code}`);

      const feed: Locator = card(page, language.feed);
      const rolledBack: Locator = feedEntry(
        feed,
        "Rolling checkout-api back",
      ).getByTestId("feed-entry-time");
      await expect(rolledBack).toBeVisible({ timeout: 30000 });

      expect(await plainText(rolledBack)).toContain(language.ago);

      for (const time of await feed.getByTestId("feed-entry-time").all()) {
        expect(await plainText(time)).not.toContain("ago");
      }
    });
  }

  test("an entry reads as a sentence that starts with who did it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const feed: Locator = card(page, "Incident Feed");

    // "✅ Changed Incident #1042 State to Resolved", by Maya Chen.
    const resolved: Locator = feedEntry(feed, "Resolved").first();
    expect(await plainText(resolved.getByTestId("feed-entry-lead"))).toBe(
      "Maya Chen changed Incident #1042 State to Resolved",
    );
    expect(await plainText(resolved)).not.toContain("✅");

    // A note is hers too, said above what she wrote.
    const note: Locator = feedEntry(feed, "Rolling checkout-api back");
    expect(await plainText(note.getByTestId("feed-entry-lead"))).toBe(
      "Maya Chen posted private note for this Incident #1042:",
    );
    expect(await plainText(note)).not.toContain("📄");
    // The rail's icon says what kind of entry it is.
    await expect(note.getByTestId("feed-entry-icon")).toBeVisible();
    await expect(note).toHaveAttribute("data-event-type", "PrivateNote");
  });

  test("a phone keeps the time above each entry, without sideways scrolling", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE);

    const feed: Locator = card(page, "Incident Feed");
    const note: Locator = feedEntry(feed, "Rolling checkout-api back");
    const [time, body] = (await documentBoxes(page, [
      note.getByTestId("feed-entry-time"),
      note.getByTestId("feed-entry-lead"),
    ])) as [Box, Box];

    expect(time.y + time.height).toBeLessThanOrEqual(body.y + 1);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(feed, "incident-feed-mobile");
  });

  test("screenshot of the incident feed", async ({ page }: { page: Page }) => {
    await openReady(page, INCIDENT_PAGE);
    await page.mouse.move(0, 0);
    await screenshotElement(card(page, "Incident Feed"), "incident-feed");
  });

  test("what someone wrote is set apart in a card, as the Notes page draws a note", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const feed: Locator = card(page, "Incident Feed");

    // Maya's note: that she posted it above, her words in the card.
    const note: Locator = feedEntry(feed, "Rolling checkout-api back");
    const noteCard: Locator = note.getByTestId("feed-entry-body");
    await expect(noteCard).toHaveAttribute("data-note", "true");
    await expect(noteCard).toContainText("Rolling checkout-api back");
    await expect(noteCard).toHaveCSS("border-top-width", "1px");
    await expect(noteCard).toHaveCSS("border-top-left-radius", "8px");
    await expect(noteCard).toHaveCSS("background-color", "rgb(255, 255, 255)");
    const [noteCardBox, leadBox] = (await documentBoxes(page, [
      noteCard,
      note.getByTestId("feed-entry-lead"),
    ])) as [Box, Box];
    expect(noteCardBox.y, "the card is under her name").toBeGreaterThan(
      leadBox.y,
    );

    // What the AI wrote is in a card too, the sentence that says so above it.
    const report: Locator = feedEntry(
      feed,
      "OneUptime AI posted a root cause analysis",
    );
    await expect(report.getByTestId("feed-entry-intro")).toHaveText(
      "OneUptime AI posted a root cause analysis",
    );
    await expect(report.getByTestId("feed-entry-body")).toHaveAttribute(
      "data-note",
      "true",
    );
    await expect(report.getByTestId("feed-entry-body")).not.toContainText(
      "OneUptime AI posted",
    );

    // Something that happened is a sentence, not a card.
    const resolved: Locator = feedEntry(feed, "Resolved").first();
    await expect(resolved.locator("[data-note]")).toHaveCount(0);
  });

  test("a note's card follows the dark theme", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "theme=dark");

    const noteCard: Locator = feedEntry(
      card(page, "Incident Feed"),
      "Rolling checkout-api back",
    ).getByTestId("feed-entry-body");

    await expect(noteCard).toHaveAttribute("data-note", "true");
    await expect(noteCard).not.toHaveCSS(
      "background-color",
      "rgb(255, 255, 255)",
    );
    await expect(noteCard).not.toHaveCSS("color", "rgb(31, 41, 55)");
  });

  test("a maintenance event's created entry reads as the sentence of whoever created it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE);

    const created: Locator = feedEntry(
      card(page, "Scheduled Maintenance Feed"),
      "Primary database failover drill",
    );

    expect(await plainText(created.getByTestId("feed-entry-lead"))).toBe(
      "Jordan Patel created Scheduled Maintenance #58",
    );
    // The heading it was written with is not drawn as one.
    await expect(created.getByRole("heading")).toHaveCount(0);
    await expect(created).not.toContainText("🕒");
  });

  test("an on-call run folds into its newest entry, unfolds in place with Show fewer at its end, and keyboard focus follows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "feed=oncall-run");

    const feed: Locator = card(page, "Incident Feed");
    const head: Locator = feedEntry(feed, "Sam Rivera acknowledged the page");
    const showMore: Locator = feed.getByRole("button", {
      name: "Show 4 more on-call updates",
    });

    // Folded: one entry, its button under it, the rest out of the feed.
    await expect(head).toHaveCount(1);
    await expect(head.getByTestId("feed-burst-toggle")).toHaveText(
      "Show 4 more on-call updates",
    );
    await expect(feedEntry(feed, "paged nobody")).toHaveCount(0);
    await expect(feedEntry(feed, "started paging")).toHaveCount(0);

    await showMore.focus();
    await page.keyboard.press("Enter");

    // Unfolded in place, in order, ending with the run's start.
    const run: Array<string> = [];
    for (const entry of await feed
      .locator('[data-testid="feed-entry"][data-event-type="OnCallPolicy"]')
      .all()) {
      run.push(await plainText(entry));
    }
    expect(run.length).toBe(5);
    expect(run[0]).toContain(
      "Sam Rivera acknowledged the page from on-call policy Checkout primary on-call at First responders (Level 1 of 3, schedule EU days) via SMS.",
    );
    expect(run[1]).toContain(
      "paged nobody at Platform leads (Level 2 of 3): nobody was on call",
    );
    /*
     * #13776: the page's entry says it is under way, and the email that
     * could not be sent follows it - not "paged Sam Rivera via ... email"
     * and then "could not page Sam Rivera via email".
     */
    expect(run[2]).toContain(
      "could not page Sam Rivera via email at First responders (Level 1 of 3, schedule EU days).",
    );
    expect(run[3]).toContain(
      "is paging Sam Rivera via SMS, push notification and email at First responders (Level 1 of 3, schedule EU days).",
    );
    for (const entry of run) {
      expect(entry).not.toContain("paged Sam Rivera");
    }
    expect(run[4]).toContain("started paging");

    // Show fewer ends the group, under its last entry, not after its first.
    const showFewer: Locator = feed.getByRole("button", { name: "Show fewer" });
    await expect(showFewer).toHaveCount(1);
    await expect(
      feedEntry(feed, "started paging").getByRole("button", {
        name: "Show fewer",
      }),
    ).toHaveCount(1);
    await expect(head.getByTestId("feed-burst-toggle")).toHaveCount(0);

    // The button pressed went away: focus is on the first entry it unfolded.
    const focused: string = await page.evaluate((): string => {
      return document.activeElement?.textContent || "";
    });
    expect(focused).toContain("paged nobody at Platform leads");

    // Folding it again hands focus back to the button that unfolds it.
    await showFewer.focus();
    await page.keyboard.press("Enter");
    await expect(feedEntry(feed, "paged nobody")).toHaveCount(0);
    await expect(showMore).toBeFocused();

    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("a page whose email could not be sent: the feed says the page is under way, then that the email could not be sent, as Who Was Told does (#13776)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1400 });
    await openReady(page, INCIDENT_PAGE, "feed=oncall-run");

    const feed: Locator = card(page, "Incident Feed");
    await feed
      .getByRole("button", { name: "Show 4 more on-call updates" })
      .click();

    const underWay: Locator = feedEntry(feed, "is paging Sam Rivera");
    const failed: Locator = feedEntry(feed, "could not page Sam Rivera");
    await expect(underWay).toHaveCount(1);
    await expect(failed).toHaveCount(1);
    await expect(feedEntry(feed, "paged Sam Rivera")).toHaveCount(0);

    await screenshotBetween(
      page,
      feedEntry(feed, "Sam Rivera acknowledged the page"),
      feedEntry(feed, "started paging"),
      "incident-feed-page-under-way",
    );

    // Who Was Told: the SMS and the push went out, the email failed.
    const person: Locator = whoWasToldCard(page).getByTestId(
      "who-was-told-person",
    );
    await expect(person).toHaveAttribute("data-status", "Acknowledged");
    await expect(whoWasToldLines(person)).toHaveText([
      "Paged by Checkout primary on-call · Level 1 · Schedule EU days",
      "SMS, Push notification, Email · 1 failed · Sep 14, 6:04 PM",
    ]);
    await person.getByTestId("who-was-told-details-toggle").click();
    expect(await whoWasToldDetails(person)).toEqual([
      "who-was-told-page: Acknowledged",
      "who-was-told-notification: Delivered",
      "who-was-told-notification: Sent",
      "who-was-told-notification: Failed",
    ]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Whom an owner notification reached
 * ---------------------------------------------------------------------------
 *
 * The feed said that owners were notified, and named owners who had turned
 * the notification off (#21996). ?feed=owners-told adds two entries to
 * incident #1042's feed, in the server's words: one that reached Maya and
 * nobody else, and one that reached nobody.
 */
test.describe("whom an owner notification reached", () => {
  test("the feed names the owners it reached, and says why it did not reach the others", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "feed=owners-told");

    const feed: Locator = card(page, "Incident Feed");
    const told: Locator = feedEntry(
      feed,
      "Owners were notified that this incident was created.",
    );
    const nobody: Locator = feedEntry(
      feed,
      "No owners were notified that this incident is now Acknowledged, as this notification is off in their settings.",
    );
    await expect(told).toHaveCount(1);
    await expect(nobody).toHaveCount(1);
    await expect(told).not.toContainText("Jordan Patel");

    await told.getByRole("button", { name: "Show owners" }).click();
    await expect(told.getByRole("listitem")).toHaveText(["Maya Chen"]);
    await expect(told).toContainText(
      "Not notified again, as the on-call page reached them: Sam Rivera.",
    );
    await expect(told).toContainText(
      "Not notified, as this notification is off in their settings: Alex Kim, Jordan Patel.",
    );

    await nobody.getByRole("button", { name: "Show owners" }).click();
    await expect(nobody.getByRole("listitem")).toHaveCount(0);
    await expect(nobody).toContainText(
      "Not notified, as this notification is off in their settings: Alex Kim, Jordan Patel, Maya Chen, Sam Rivera.",
    );
    await expect(
      nobody.getByRole("button", { name: "Hide details" }),
    ).toHaveAttribute("aria-expanded", "true");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });
});

/*
 * ---------------------------------------------------------------------------
 * Links and quotes in a note
 * ---------------------------------------------------------------------------
 *
 * A customer's feedback: a link in a note - the file a saved Slack message
 * carried, an attachment - took over the OneUptime tab, and quoted text
 * showed an amber exclamation mark, as if it were a warning.
 * ?feed=links-and-quotes adds a private note saved from a Slack message to
 * incident #1042's feed: a quote, the message's file, a callout, links to
 * another incident and to the docs, and the note's attachment. Here each
 * link is opened, and the quote and the callout are measured, in a real
 * browser with the real Markdown parser.
 */
const SLACK_FILE_URL: string =
  "https://acme.slack.com/files/U0123ABCD/F0123ABCD/image.png";
const NOTE_ATTACHMENT_PATH: string = `/api/incident-internal-note/attachment/${PROJECT_ID}/${uuid("91000000", 1)}/${uuid("92000000", 1)}`;
const QUOTED_WORDS: string = "They said the payment provider is degraded";

function savedNote(page: Page): Locator {
  return feedEntry(card(page, "Incident Feed"), QUOTED_WORDS);
}

async function computedStyleOf(
  locator: Locator,
  properties: Array<string>,
): Promise<Record<string, string>> {
  return await locator.evaluate(
    (element: Element, names: Array<string>): Record<string, string> => {
      const style: CSSStyleDeclaration = window.getComputedStyle(element);
      const values: Record<string, string> = {};
      for (const name of names) {
        values[name] = style.getPropertyValue(name);
      }
      return values;
    },
    properties,
  );
}

test.describe("links and quotes in a note", () => {
  test("the file a saved Slack message carried opens in a new tab, and the incident stays open", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page
      .context()
      .route("https://acme.slack.com/**", async (route: PlaywrightRoute) => {
        await route.fulfill({
          status: 200,
          contentType: "text/plain",
          body: "image.png",
        });
      });
    await openReady(page, INCIDENT_PAGE, "feed=links-and-quotes");

    const fileLink: Locator = savedNote(page).getByRole("link", {
      name: "image.png",
    });

    await expect(fileLink).toHaveAttribute("href", SLACK_FILE_URL);
    await expect(fileLink).toHaveAttribute("target", "_blank");
    await expect(fileLink).toHaveAttribute("rel", "noopener noreferrer");
    await expect(fileLink).toHaveAttribute(
      "aria-description",
      "Opens in a new tab",
    );

    const [tab] = await Promise.all([
      page.context().waitForEvent("page"),
      fileLink.click(),
    ]);
    await tab.waitForLoadState();

    expect(tab.url()).toBe(SLACK_FILE_URL);
    // Cut loose from the page that opened it.
    expect(
      await tab.evaluate((): boolean => {
        return window.opener === null;
      }),
    ).toBe(true);

    // The incident is still open, where it was.
    expect(new URL(page.url()).pathname).toBe(INCIDENT_PATH);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      INCIDENT_PAGE.pageTitle,
    );
    await tab.close();
  });

  test("the note's attachment opens in a new tab once the session is refreshed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page
      .context()
      .route(`**${NOTE_ATTACHMENT_PATH}`, async (route: PlaywrightRoute) => {
        await route.fulfill({
          status: 200,
          contentType: "text/plain",
          body: "runbook",
        });
      });
    await openReady(page, INCIDENT_PAGE, "feed=links-and-quotes");

    const attachment: Locator = savedNote(page).getByRole("link", {
      name: "runbook.pdf",
    });

    await expect(attachment).toHaveAttribute("href", NOTE_ATTACHMENT_PATH);
    await expect(attachment).toHaveAttribute("target", "_blank");
    await expect(attachment).toHaveAttribute("rel", "noopener noreferrer");

    const [tab] = await Promise.all([
      page.context().waitForEvent("page"),
      attachment.click(),
    ]);
    await tab.waitForURL(`**${NOTE_ATTACHMENT_PATH}`);

    expect(new URL(tab.url()).pathname).toBe(NOTE_ATTACHMENT_PATH);
    expect(new URL(page.url()).pathname).toBe(INCIDENT_PATH);
    expect((await apiRequestsTo(page, "/identity/refresh-token")).length).toBe(
      1,
    );
    await tab.close();
  });

  test("a link to another incident stays in the tab; one to the docs opens a new one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "feed=links-and-quotes");

    const otherIncident: Locator = savedNote(page).getByRole("link", {
      name: "Incident #1036",
    });
    const docs: Locator = savedNote(page).getByRole("link", {
      name: "failover runbook",
    });

    await expect(docs).toHaveAttribute("target", "_blank");
    await expect(docs).toHaveAttribute("rel", "noopener noreferrer");

    await expect(otherIncident).not.toHaveAttribute("target", /.*/);
    await expect(otherIncident).not.toHaveAttribute("rel", /.*/);
    await expect(otherIncident).not.toHaveAttribute("aria-description", /.*/);

    let openedTabs: number = 0;
    page.context().on("page", () => {
      openedTabs += 1;
    });

    // A mark on this page's window: a page loaded again would not have it.
    await page.evaluate((): void => {
      (window as unknown as { keptAcrossTheLink: boolean }).keptAcrossTheLink =
        true;
    });

    await Promise.all([
      page.waitForURL(`**${incidentPath(1036)}`),
      otherIncident.click(),
    ]);

    expect(openedTabs).toBe(0);
    expect(page.context().pages()).toHaveLength(1);
    // Opened inside the app, as its own links open: the app was not loaded again.
    expect(
      await page.evaluate((): boolean => {
        return Boolean(
          (window as unknown as { keptAcrossTheLink?: boolean })
            .keptAcrossTheLink,
        );
      }),
    ).toBe(true);
  });

  test("quoted text is a quote: a grey bar and lighter text, with no icon", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "feed=links-and-quotes");

    const quote: Locator = savedNote(page)
      .locator("blockquote")
      .filter({ hasText: QUOTED_WORDS });

    await expect(quote).toBeVisible();
    await expect(quote.locator("svg")).toHaveCount(0);
    await expect(quote).not.toHaveAttribute("role", /.*/);

    expect(
      await computedStyleOf(quote, [
        "border-left-width",
        "border-left-style",
        "border-left-color",
        "border-top-width",
        "background-color",
        "padding-left",
      ]),
    ).toEqual({
      "border-left-width": "3px",
      "border-left-style": "solid",
      // border-gray-300, as the editor draws a quote.
      "border-left-color": "rgb(209, 213, 219)",
      "border-top-width": "0px",
      "background-color": "rgba(0, 0, 0, 0)",
      "padding-left": "12px",
    });
    // text-gray-600: lighter than the note's own text-gray-700.
    expect(await computedStyleOf(quote.locator("p"), ["color"])).toEqual({
      color: "rgb(75, 85, 99)",
    });

    await screenshotElement(savedNote(page), "feed-note-links-and-quotes");
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    // In text read right to left, the bar is on the side it starts from.
    await quote.evaluate((element: Element): void => {
      element.setAttribute("dir", "rtl");
    });
    expect(
      await computedStyleOf(quote, [
        "border-right-width",
        "border-left-width",
        "padding-right",
      ]),
    ).toEqual({
      "border-right-width": "3px",
      "border-left-width": "0px",
      "padding-right": "12px",
    });
  });

  test("a callout the note asked for is a panel with its sign", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "feed=links-and-quotes");

    const callout: Locator = savedNote(page).getByRole("note", {
      name: "Warning",
    });

    await expect(callout).toBeVisible();
    await expect(callout).toHaveAttribute("data-callout", "warning");
    expect(await plainText(callout)).toBe(
      "Do not restart the primary. Fail over to the replica first.",
    );
    await expect(callout.locator("svg")).toBeVisible();
    expect(
      await computedStyleOf(callout, ["background-color", "border-top-color"]),
    ).toEqual({
      // bg-amber-50 and border-amber-200.
      "background-color": "rgb(255, 251, 235)",
      "border-top-color": "rgb(253, 230, 138)",
    });
  });

  test("in the dark theme the quote and the callout take the theme's colours", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "feed=links-and-quotes&theme=dark");

    const quote: Locator = savedNote(page)
      .locator("blockquote")
      .filter({ hasText: QUOTED_WORDS });

    expect(await computedStyleOf(quote, ["border-left-color"])).toEqual({
      // --ou-border-strong in the dark theme.
      "border-left-color": "rgb(100, 116, 139)",
    });
    expect(await computedStyleOf(quote.locator("p"), ["color"])).toEqual({
      // --ou-text-muted in the dark theme.
      color: "rgb(203, 213, 225)",
    });

    const callout: Locator = savedNote(page).getByRole("note", {
      name: "Warning",
    });

    expect(
      await computedStyleOf(callout, ["background-color", "border-top-color"]),
    ).toEqual({
      "background-color": "rgba(120, 53, 15, 0.32)",
      "border-top-color": "rgba(251, 191, 36, 0.42)",
    });
    expect(await computedStyleOf(callout.locator("svg"), ["color"])).toEqual({
      color: "rgb(251, 191, 36)",
    });

    await screenshotElement(savedNote(page), "feed-note-links-and-quotes-dark");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Open in Slack / Open in Microsoft Teams / Open in Mattermost
 * ---------------------------------------------------------------------------
 *
 * A record a workspace notification rule made a channel for has a button in
 * its header that opens that channel (?channels= picks the record's
 * channels). One channel is a link that opens in a new tab; a workspace with
 * several is a menu of them; no channel, no button.
 */

const SLACK_CHANNEL_URL: string =
  "https://slack.com/app_redirect?channel=C0ACME0001&team=T0ACMECOM";
const MATTERMOST_CHANNEL_URL: string =
  "https://chat.acme-commerce.example/acme/channels/incident-1042-checkout-latency";

/*
 * The chat products' own websites, answered here: a channel opens in a new
 * tab, and a test of the button that opens it does not depend on another
 * company's website, nor on a way out to the internet.
 */
const CHAT_WEBSITES: RegExp =
  /^https:\/\/(?:[a-z0-9-]+\.)*(?:slack\.com|teams\.microsoft\.com|chat\.acme-commerce\.example)\//;

async function answerChatWebsites(page: Page): Promise<void> {
  await page
    .context()
    .route(CHAT_WEBSITES, async (route: PlaywrightRoute): Promise<void> => {
      await route.fulfill({
        status: 200,
        contentType: "text/plain",
        body: "The channel",
      });
    });
}

test.describe("Open in Slack / Microsoft Teams / Mattermost", () => {
  test("no channel, no button", async ({ page }: { page: Page }) => {
    await openReady(page, INCIDENT_PAGE);

    await expect(
      heroActions(page).getByRole("link", { name: "Open in Slack" }),
    ).toHaveCount(0);
    await expect(
      heroActions(page).getByRole("button", { name: "Open in Slack" }),
    ).toHaveCount(0);
    // The page asked, for this incident.
    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      `/workspace-channel-link/incident/${INCIDENT_ID}`,
    );
    expect(requests).not.toHaveLength(0);
    expect(requests[0]!.method).toBe("GET");
  });

  test("an incident's Slack channel is a link in its header, opening in a new tab", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack");

    const slack: Locator = heroActions(page).getByRole("link", {
      name: "Open in Slack",
    });

    await expect(slack).toHaveAttribute("href", SLACK_CHANNEL_URL);
    await expect(slack).toHaveAttribute("target", "_blank");
    await expect(slack).toHaveAttribute("rel", "noopener noreferrer");

    // Pointing at the button names the channel (the card names it too).
    await slack.hover();
    await expect(
      page
        .locator("[data-tippy-root]")
        .getByText("#incident-1042-checkout-latency"),
    ).toBeVisible();
    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "incident-hero-open-in-chat");
  });

  test("a Microsoft Teams channel is a link to Teams, with its team", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=teams");

    const teams: Locator = heroActions(page).getByRole("link", {
      name: "Open in Microsoft Teams",
    });
    const teamsUrl: URL = new URL((await teams.getAttribute("href")) || "");

    expect(teamsUrl.host).toBe("teams.microsoft.com");
    expect(teamsUrl.searchParams.get("groupId")).toBe(
      "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b",
    );
    await expect(teams).toHaveAttribute("rel", "noopener noreferrer");
  });

  /*
   * Mattermost is a server of the customer's own: the link is on the server
   * the project was connected to, and the card's link to the channel too.
   */
  test("a Mattermost channel is a link to the project's own server, and its card says who is in it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=mattermost");

    const mattermost: Locator = heroActions(page).getByRole("link", {
      name: "Open in Mattermost",
    });

    await expect(mattermost).toHaveAttribute("href", MATTERMOST_CHANNEL_URL);
    await expect(mattermost).toHaveAttribute("target", "_blank");
    await expect(mattermost).toHaveAttribute("rel", "noopener noreferrer");

    await mattermost.hover();
    await expect(
      page
        .locator("[data-tippy-root]")
        .getByText("incident-1042-checkout-latency", { exact: true }),
    ).toBeVisible();
    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "incident-hero-open-in-mattermost");

    const card: Locator = page.getByTestId("record-channel-members-card");

    await expect(
      page.getByText("Mattermost Channel", { exact: true }),
    ).toBeVisible();
    await expect(card.getByTestId("record-channel-name")).toHaveAttribute(
      "href",
      MATTERMOST_CHANNEL_URL,
    );
    expect(
      await apiRequestsTo(
        page,
        `/workspace-channel-members/incident/${INCIDENT_ID}`,
      ),
    ).toHaveLength(1);
  });

  test("channels in Slack and Mattermost: one Open channel that lists them, and one card that lists them both", async ({
    page,
  }: {
    page: Page;
  }) => {
    await answerChatWebsites(page);
    await openReady(page, INCIDENT_PAGE, "channels=mattermost,slack");

    await expect(heroActions(page).getByRole("link")).toHaveCount(0);

    await heroActions(page)
      .getByRole("button", { name: "Open channel" })
      .click();

    const menu: Locator = page.getByRole("menu");
    await expect(menu.getByRole("menuitem")).toHaveText([
      "Slack · #incident-1042-checkout-latency",
      "Mattermost · incident-1042-checkout-latency",
    ]);
    await screenshotElement(
      hero(page),
      "incident-hero-open-channel-mattermost",
    );

    await expect(page.getByTestId("record-channel-members-card")).toHaveCount(
      1,
    );
    await expect(
      page.getByText("Chat Channels", { exact: true }),
    ).toBeVisible();
    await expect(page.getByTestId("record-channel-name")).toHaveText([
      "#incident-1042-checkout-latency",
      "incident-1042-checkout-latency",
    ]);

    const opened: Promise<Page> = page.context().waitForEvent("page");
    await menu
      .getByRole("menuitem", {
        name: "Mattermost · incident-1042-checkout-latency",
      })
      .click();
    const tab: Page = await opened;
    await expect(tab).toHaveURL(MATTERMOST_CHANNEL_URL);
    await tab.close();
  });

  /*
   * "Open in Slack" and "Open in Microsoft Teams" beside Acknowledge and
   * Resolve are more than the header's one row holds at 1280px. Channels in
   * both products share one Open channel menu instead.
   */
  test("channels in Slack and Teams: one Open channel that lists them all, and the actions keep one row", async ({
    page,
  }: {
    page: Page;
  }) => {
    await answerChatWebsites(page);
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openReady(page, INCIDENT_PAGE, "channels=slack,teams&state=created");

    await expect(heroActions(page).getByRole("link")).toHaveCount(0);

    const button: Locator = heroActions(page).getByRole("button", {
      name: "Open channel",
    });
    await expect(button).toHaveAttribute("aria-haspopup", "menu");

    await waitForProductionFont(page);
    expect(await heroActionRows(page)).toEqual([
      ["Acknowledge", "Resolve", "Post Update", "Open channel"],
    ]);

    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "incident-hero-open-channel");

    await button.click();
    const menu: Locator = page.getByRole("menu");
    await expect(menu.getByRole("menuitem")).toHaveText([
      "Slack · #incident-1042-checkout-latency",
      "Microsoft Teams · incident-1042-checkout-latency",
    ]);
    await screenshotElement(hero(page), "incident-hero-open-channel-menu");

    const opened: Promise<Page> = page.context().waitForEvent("page");
    await menu
      .getByRole("menuitem", {
        name: "Microsoft Teams · incident-1042-checkout-latency",
      })
      .click();
    const tab: Page = await opened;
    await expect(tab).toHaveURL(/^https:\/\/teams\.microsoft\.com\//);
    await tab.close();
  });

  test("two Slack channels: one Open in Slack that lists both", async ({
    page,
  }: {
    page: Page;
  }) => {
    await answerChatWebsites(page);
    await openReady(page, INCIDENT_PAGE, "channels=slack,slack2");

    const button: Locator = heroActions(page).getByRole("button", {
      name: "Open in Slack",
    });
    await expect(button).toHaveAttribute("aria-haspopup", "menu");
    await button.click();

    const menu: Locator = page.getByRole("menu");
    await expect(menu.getByRole("menuitem")).toHaveText([
      "#incident-1042-checkout-latency",
      "#sre-war-room",
    ]);

    const opened: Promise<Page> = page.context().waitForEvent("page");
    await menu.getByRole("menuitem", { name: "#sre-war-room" }).click();
    const tab: Page = await opened;
    await expect(tab).toHaveURL(/C0ACME0002/);
    await tab.close();
  });

  for (const channelPage of [
    { eventPage: ALERT_PAGE, recordType: "alert" },
    {
      eventPage: SCHEDULED_MAINTENANCE_PAGE,
      recordType: "scheduled-maintenance",
    },
    { eventPage: INCIDENT_EPISODE_PAGE, recordType: "incident-episode" },
    { eventPage: ALERT_EPISODE_PAGE, recordType: "alert-episode" },
  ]) {
    test(`the ${channelPage.recordType} page has it too`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, channelPage.eventPage, "channels=slack");

      await expect(
        heroActions(page).getByRole("link", { name: "Open in Slack" }),
      ).toHaveAttribute("href", SLACK_CHANNEL_URL);
      expect(
        await apiRequestsTo(
          page,
          `/workspace-channel-link/${channelPage.recordType}/${
            new URL(page.url()).pathname.split("/").pop() || ""
          }`,
        ),
      ).not.toHaveLength(0);
    });
  }

  test("a failure to read the channels hides the buttons and breaks nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack&fail=channel-links");

    await expect(
      heroActions(page).getByRole("link", { name: "Open in Slack" }),
    ).toHaveCount(0);
    await expectNoErrorStates(page);
  });

  test("a phone shows the buttons without sideways scrolling", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE, "channels=slack,slack2,teams");

    await expect(
      heroActions(page).getByRole("button", { name: "Open channel" }),
    ).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "incident-hero-open-in-chat-mobile");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Escalate (the action first called "Pass it on")
 * ---------------------------------------------------------------------------
 *
 * The person an on-call policy is paging about a record, who cannot take
 * it, escalates the page from its header: the policy pages its next level
 * at once instead of waiting. Only they see the button (?paged= picks the
 * records the viewer is paged about; ?passOn= what escalating does). It asks
 * first, in the maintainer's words - "Escalate Incident?", "This will
 * immediately page Platform leads (Level 2 of 3), without waiting.", "You
 * will not be paged again for this incident.", Cancel and Escalate - and
 * then says what it did, or why there was nothing to escalate.
 */

function escalateButton(page: Page): Locator {
  return heroActions(page).getByRole("button", { name: "Escalate" });
}

function escalateDialog(page: Page): Locator {
  return page.getByRole("dialog");
}

async function dialogLines(page: Page, testId: string): Promise<Array<string>> {
  return (
    await escalateDialog(page).getByTestId(testId).locator("p").allInnerTexts()
  ).map((line: string): string => {
    return line.trim();
  });
}

const NEXT_LEVEL: string =
  "This will immediately page Platform leads (Level 2 of 3), without waiting.";

const NOT_PAGED_AGAIN: string =
  "This policy will not page you again for this incident.";

test.describe("Escalate", () => {
  test("somebody the policy is not paging sees no button, and the page asked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=created");

    await expect(escalateButton(page)).toHaveCount(0);

    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      `/on-call-page/pass-on/incident/${INCIDENT_ID}`,
    );
    expect(requests).not.toHaveLength(0);
    expect(requests[0]!.method).toBe("GET");
  });

  test("the person being paged escalates: the maintainer's dialog first, then what it did", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "paged=incident&state=created");

    // After the state buttons it is the alternative to.
    const button: Locator = escalateButton(page);
    await expect(button).toBeVisible();
    const order: Array<string> = (
      await heroActions(page).getByRole("button").allInnerTexts()
    ).map((text: string): string => {
      return text.trim();
    });
    expect(order).toContain("Acknowledge");
    expect(order.indexOf("Escalate")).toBeGreaterThan(
      order.indexOf("Acknowledge"),
    );
    expect(order).not.toContain("Pass it on");

    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "incident-hero-escalate");

    await button.click();
    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Escalate Incident?",
    );
    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      NEXT_LEVEL,
      NOT_PAGED_AGAIN,
    ]);
    await expect(
      escalateDialog(page).getByTestId("modal-footer-close-button"),
    ).toHaveText("Cancel");
    await expect(
      escalateDialog(page).getByTestId("modal-footer-submit-button"),
    ).toHaveText("Escalate");
    await screenshotElement(escalateDialog(page), "escalate-dialog-ask");

    // Nothing is escalated until they say so.
    expect(
      (
        await apiRequestsTo(
          page,
          `/on-call-page/pass-on/incident/${INCIDENT_ID}`,
        )
      ).filter((request: RecordedApiRequest): boolean => {
        return request.method === "POST";
      }),
    ).toHaveLength(0);

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Incident escalated",
    );
    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "The policy is now paging Platform leads (Level 2 of 3): Sam Lee and Priya Patel.",
      NOT_PAGED_AGAIN,
    ]);
    await screenshotElement(escalateDialog(page), "escalate-dialog-done");

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();
    await expect(escalateDialog(page)).toHaveCount(0);

    // No longer paged about it: the button is gone.
    await expect(escalateButton(page)).toHaveCount(0);
    expect(
      (
        await apiRequestsTo(
          page,
          `/on-call-page/pass-on/incident/${INCIDENT_ID}`,
        )
      ).filter((request: RecordedApiRequest): boolean => {
        return request.method === "POST";
      }),
    ).toHaveLength(1);
  });

  test("Cancel escalates nothing", async ({ page }: { page: Page }) => {
    await openReady(page, INCIDENT_PAGE, "paged=incident&state=created");

    await escalateButton(page).click();
    await escalateDialog(page).getByTestId("modal-footer-close-button").click();

    await expect(escalateDialog(page)).toHaveCount(0);
    await expect(escalateButton(page)).toBeVisible();
    expect(
      (
        await apiRequestsTo(
          page,
          `/on-call-page/pass-on/incident/${INCIDENT_ID}`,
        )
      ).filter((request: RecordedApiRequest): boolean => {
        return request.method === "POST";
      }),
    ).toHaveLength(0);
  });

  test("a level nobody named is called by its place, never 'Level 2 (Level 2 of 3)'", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=unnamed",
    );

    await escalateButton(page).click();

    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      "This will immediately page Level 2 of 3, without waiting.",
      NOT_PAGED_AGAIN,
    ]);
    await screenshotElement(escalateDialog(page), "escalate-dialog-unnamed");

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "The policy is now paging Level 2 of 3: Sam Lee and Priya Patel.",
      NOT_PAGED_AGAIN,
    ]);
  });

  test("the last level, with Repeat Policy on: the first level is paged again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=restart",
    );

    await escalateButton(page).click();

    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      "There is no level after yours, so this will immediately page First responders (Level 1 of 3) again, without waiting.",
      NOT_PAGED_AGAIN,
    ]);
    await expect(
      escalateDialog(page).getByTestId("pass-on-warning"),
    ).toHaveCount(0);
    await screenshotElement(escalateDialog(page), "escalate-dialog-restart");
  });

  test("others on the level are still paged: who, and when the policy pages the next level", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=others",
    );

    await escalateButton(page).click();

    const lines: Array<string> = await dialogLines(page, "pass-on-preview");
    expect(lines[0]).toContain(
      "Bob Smith is still being paged. If nobody acknowledges by ",
    );
    expect(lines[0]).toContain(
      ", the policy pages Platform leads (Level 2 of 3) next.",
    );
    // Twenty minutes away, today: the time alone, with no date in front of it.
    expect(lines[0]).toContain("by 6:40 PM ");
    expect(lines[0]).not.toContain("2026");
    expect(lines[1]).toBe(NOT_PAGED_AGAIN);
    await expect(
      escalateDialog(page).getByTestId("pass-on-warning"),
    ).toHaveCount(0);
    await screenshotElement(escalateDialog(page), "escalate-dialog-others");
  });

  test("nobody left to page: the dialog warns about it first, before and after", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=stopped",
    );

    await escalateButton(page).click();

    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Escalate Incident?",
    );
    const asked: Locator = escalateDialog(page).getByTestId("pass-on-warning");
    await expect(asked).toHaveText(
      "Nobody else is left to page: paging stops, and somebody needs to take it.",
    );
    await expect(asked).toHaveAttribute("role", "alert");
    // The warning, then the one line about the reader.
    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      NOT_PAGED_AGAIN,
    ]);
    const [warningBox, lineBox] = await boxesInOneFrame([
      asked,
      escalateDialog(page).getByTestId("pass-on-preview").locator("p").first(),
    ]);
    expect(warningBox!.y).toBeLessThan(lineBox!.y);
    await screenshotElement(
      escalateDialog(page),
      "escalate-dialog-stopped-ask",
    );

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Incident escalated",
    );
    await expect(
      escalateDialog(page).getByTestId("pass-on-warning"),
    ).toHaveText(
      "Nobody else is left to page, so paging stopped. Somebody needs to take it.",
    );
    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      NOT_PAGED_AGAIN,
    ]);
    await screenshotElement(
      escalateDialog(page),
      "escalate-dialog-stopped-done",
    );
  });

  test("two policies paging about the same record: each line names its policy", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=two",
    );

    await escalateButton(page).click();

    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      `Checkout on-call: ${NEXT_LEVEL}`,
      `Payments escalation: ${NEXT_LEVEL}`,
      NOT_PAGED_AGAIN,
    ]);
  });

  test("somebody acknowledged it meanwhile: it says so, nothing is escalated, and the header reads the incident again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=acknowledged",
    );

    await expect(heroActions(page).getByRole("button")).toHaveText([
      "Acknowledge",
      "Resolve",
      "Escalate",
      "Post Update",
    ]);

    await escalateButton(page).click();
    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    // Why, in a few words: not the button's "Escalate", an instruction.
    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Already acknowledged",
    );
    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "Sam Rivera acknowledged it already, so there is nothing to escalate.",
    ]);
    await screenshotElement(
      escalateDialog(page),
      "escalate-dialog-acknowledged",
    );

    /*
     * Behind the dialog the page read the incident again (#4914): the
     * header no longer offers Acknowledge for an incident Sam took, nor
     * Escalate for a page that is over.
     */
    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();
    await expect(escalateDialog(page)).toHaveCount(0);
    await expect(heroActions(page).getByRole("button")).toHaveText([
      "Resolve",
      "Post Update",
    ]);
    await expect(currentState(page)).toHaveText("Acknowledged");
  });

  test("a failed request keeps the question open, with an error", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&fail=pass-on",
    );

    await escalateButton(page).click();
    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    await expect(
      escalateDialog(page).getByText("Could not escalate. Please try again."),
    ).toBeVisible();
    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Escalate Incident?",
    );
  });

  test("when the server cannot say, there is no button and nothing breaks", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&fail=pass-on-read",
    );

    await expect(escalateButton(page)).toHaveCount(0);
    await expectNoErrorStates(page);
  });

  for (const escalatePage of [
    {
      eventPage: ALERT_PAGE,
      recordType: "alert",
      question: "Escalate Alert?",
      notPagedAgain: "This policy will not page you again for this alert.",
    },
    {
      eventPage: INCIDENT_EPISODE_PAGE,
      recordType: "incident-episode",
      question: "Escalate Episode?",
      notPagedAgain: "This policy will not page you again for this episode.",
    },
    {
      eventPage: ALERT_EPISODE_PAGE,
      recordType: "alert-episode",
      question: "Escalate Episode?",
      notPagedAgain: "This policy will not page you again for this episode.",
    },
  ]) {
    test(`the ${escalatePage.recordType} page has it too, asking about itself`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(
        page,
        escalatePage.eventPage,
        `paged=${escalatePage.recordType}&state=created`,
      );

      await expect(escalateButton(page)).toBeVisible();
      expect(
        await apiRequestsTo(
          page,
          `/on-call-page/pass-on/${escalatePage.recordType}/${
            new URL(page.url()).pathname.split("/").pop() || ""
          }`,
        ),
      ).not.toHaveLength(0);

      await escalateButton(page).click();
      await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
        escalatePage.question,
      );
      expect(await dialogLines(page, "pass-on-preview")).toEqual([
        NEXT_LEVEL,
        escalatePage.notPagedAgain,
      ]);
    });
  }

  test("scheduled maintenance pages nobody, so it never asks", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, SCHEDULED_MAINTENANCE_PAGE, "paged=incident");

    await expect(escalateButton(page)).toHaveCount(0);
    expect(
      (await fixture(page)).apiRequests.filter(
        (request: RecordedApiRequest): boolean => {
          return request.url.includes("/on-call-page/pass-on/");
        },
      ),
    ).toHaveLength(0);
  });

  /*
   * The incident and the alert page, and the dialog over each, at a laptop's
   * width and a phone's, in the light and the dark theme.
   */
  for (const look of [
    {
      eventPage: INCIDENT_PAGE,
      recordType: "incident",
      question: "Escalate Incident?",
    },
    {
      eventPage: ALERT_PAGE,
      recordType: "alert",
      question: "Escalate Alert?",
    },
  ]) {
    for (const width of [1280, 390]) {
      for (const theme of ["light", "dark"]) {
        test(`the ${look.recordType} page and its dialog at ${width}px, ${theme}`, async ({
          page,
        }: {
          page: Page;
        }) => {
          await page.setViewportSize({
            width: width,
            height: width < 600 ? 844 : 900,
          });
          await openReady(
            page,
            look.eventPage,
            `paged=${look.recordType}&state=created${
              theme === "dark" ? "&theme=dark" : ""
            }`,
          );

          const button: Locator = escalateButton(page);
          await expect(button).toBeVisible();
          // The button's words fit: nothing is cut short.
          const fits: boolean = await button.evaluate(
            (element: Element): boolean => {
              return element.scrollWidth <= element.clientWidth + 1;
            },
          );
          expect(fits).toBe(true);
          await expectNoSidewaysScroll(page, { tolerance: 1 });
          await page.mouse.move(0, 0);
          await screenshotElement(
            hero(page),
            `${look.recordType}-hero-escalate-${width}-${theme}`,
          );

          await button.click();
          await expect(
            escalateDialog(page).getByTestId("modal-title"),
          ).toHaveText(look.question);
          await expect(
            escalateDialog(page).getByTestId("modal-footer-submit-button"),
          ).toBeVisible();
          await expectNoSidewaysScroll(page, { tolerance: 1 });

          // The dialog sits inside the screen, its buttons in reach.
          const box: { x: number; width: number } | null = await escalateDialog(
            page,
          )
            .getByTestId("modal-footer-submit-button")
            .boundingBox();
          expect(box!.x).toBeGreaterThanOrEqual(0);
          expect(box!.x + box!.width).toBeLessThanOrEqual(width);

          await screenshotElement(
            escalateDialog(page),
            `${look.recordType}-escalate-dialog-${width}-${theme}`,
          );
        });
      }
    }
  }

  test("nobody left to page, in the dark theme and on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=stopped&theme=dark",
    );

    await escalateButton(page).click();
    await expect(
      escalateDialog(page).getByTestId("pass-on-warning"),
    ).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(
      escalateDialog(page),
      "escalate-dialog-stopped-ask-dark-mobile",
    );
  });

  /*
   * A phone broke the maintainer's own example inside the level's place -
   * "Platform leads (Level 2 of" / "3), without waiting." - and the time as
   * "by 6:40" / "PM GMT". Each now stays on one line; the sentence's text
   * is unchanged.
   */
  for (const width of [390, 360, 320]) {
    test(`on a ${width}px phone, a level's place and the time each stay on one line`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: width, height: 844 });
      await openReady(
        page,
        INCIDENT_PAGE,
        "paged=incident&state=created&passOn=others",
      );

      await escalateButton(page).click();

      const kept: Locator = escalateDialog(page)
        .getByTestId("pass-on-preview")
        .getByTestId("pass-on-kept-together");
      await expect(kept).toHaveText(["6:40 PM UTC", "(Level 2 of 3)"]);

      for (const phrase of await kept.all()) {
        const drawn: { lines: number; whiteSpace: string } =
          await phrase.evaluate(
            (element: Element): { lines: number; whiteSpace: string } => {
              return {
                lines: element.getClientRects().length,
                whiteSpace: getComputedStyle(element).whiteSpace,
              };
            },
          );
        expect(drawn).toEqual({ lines: 1, whiteSpace: "nowrap" });
      }

      // The sentence a reader gets is whole, and fits the screen.
      expect(await dialogLines(page, "pass-on-preview")).toEqual([
        "Bob Smith is still being paged. If nobody acknowledges by 6:40 PM UTC, the policy pages Platform leads (Level 2 of 3) next.",
        NOT_PAGED_AGAIN,
      ]);
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      // After escalating, the answer keeps them together too.
      await escalateDialog(page)
        .getByTestId("modal-footer-submit-button")
        .click();
      await expect(
        escalateDialog(page)
          .getByTestId("pass-on-answer")
          .getByTestId("pass-on-kept-together"),
      ).toHaveText(["6:40 PM UTC", "(Level 2 of 3)"]);
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Escalate to a level the person picks
 * ---------------------------------------------------------------------------
 *
 * With two or more levels after the viewer's (?passOn=levels: Platform
 * leads, DBA leads and Level 4 of 4), the Escalate dialog asks which to
 * page first - "Escalate to", a radio for each, the next level picked - and
 * its sentence follows the pick. Only a later level than the next is sent
 * (escalateTo); ?passOn=levels-gone refuses the first such POST, as a
 * server whose policy lost DBA leads meanwhile does.
 */

const PASS_ON_RUN_ID: string = uuid("73000000", 1);
const DBA_LEADS_LEVEL_ID: string = uuid("74000000", 3);
const LEVEL_4_ID: string = uuid("74000000", 4);

function levelPicker(page: Page): Locator {
  return escalateDialog(page).getByRole("radiogroup", { name: "Escalate to" });
}

async function passOnPosts(page: Page): Promise<Array<RecordedApiRequest>> {
  return (
    await apiRequestsTo(page, `/on-call-page/pass-on/incident/${INCIDENT_ID}`)
  ).filter((request: RecordedApiRequest): boolean => {
    return request.method === "POST";
  });
}

test.describe("Escalate to a level the person picks", () => {
  test("asks which level, the next picked; the sentence follows the pick, and the pick is sent", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=levels",
    );

    await escalateButton(page).click();

    const radios: Locator = levelPicker(page).getByRole("radio");
    await expect(radios).toHaveCount(3);
    await expect(
      levelPicker(page).getByLabel("Platform leads (Level 2 of 4)"),
    ).toBeChecked();
    await expect(
      levelPicker(page).getByLabel("DBA leads (Level 3 of 4)"),
    ).not.toBeChecked();
    await expect(
      levelPicker(page).getByLabel("Level 4 of 4"),
    ).not.toBeChecked();
    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      "This will immediately page Platform leads (Level 2 of 4), without waiting.",
      NOT_PAGED_AGAIN,
    ]);
    await screenshotElement(escalateDialog(page), "escalate-dialog-levels-ask");

    await levelPicker(page).getByLabel("DBA leads (Level 3 of 4)").check();

    expect(await dialogLines(page, "pass-on-preview")).toEqual([
      "This will immediately page DBA leads (Level 3 of 4), without waiting. It skips Platform leads (Level 2 of 4).",
      NOT_PAGED_AGAIN,
    ]);
    await screenshotElement(
      escalateDialog(page),
      "escalate-dialog-levels-picked",
    );

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Incident escalated",
    );
    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "The policy is now paging DBA leads (Level 3 of 4): Dana Kim.",
      NOT_PAGED_AGAIN,
    ]);
    await expect(levelPicker(page)).toHaveCount(0);

    const posts: Array<RecordedApiRequest> = await passOnPosts(page);
    expect(posts).toHaveLength(1);
    expect(posts[0]!.body).toEqual({
      escalateTo: { [PASS_ON_RUN_ID]: DBA_LEADS_LEVEL_ID },
    });
  });

  test("leaving the next level picked sends what Escalate always sent", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=levels",
    );

    await escalateButton(page).click();
    await expect(levelPicker(page)).toBeVisible();
    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "The policy is now paging Platform leads (Level 2 of 4): Sam Lee and Priya Patel.",
      NOT_PAGED_AGAIN,
    ]);

    const posts: Array<RecordedApiRequest> = await passOnPosts(page);
    expect(posts).toHaveLength(1);
    expect(posts[0]!.body).toEqual({});
  });

  test("the keyboard moves between the levels, and the pick follows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=levels",
    );

    await escalateButton(page).click();
    await levelPicker(page).getByLabel("Platform leads (Level 2 of 4)").focus();
    await page.keyboard.press("ArrowDown");

    await expect(
      levelPicker(page).getByLabel("DBA leads (Level 3 of 4)"),
    ).toBeChecked();
    await expect(
      levelPicker(page).getByLabel("DBA leads (Level 3 of 4)"),
    ).toBeFocused();
    expect((await dialogLines(page, "pass-on-preview"))[0]).toBe(
      "This will immediately page DBA leads (Level 3 of 4), without waiting. It skips Platform leads (Level 2 of 4).",
    );
  });

  test("a level gone meanwhile: Not escalated, why, and the levels as they are now", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=levels-gone",
    );

    await escalateButton(page).click();
    await levelPicker(page).getByLabel("DBA leads (Level 3 of 4)").check();
    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Not escalated",
    );
    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "The policy's levels have changed, so nothing was escalated. Escalate again to pick a level.",
    ]);

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    // Still paged: Escalate is there, with the levels the policy has now.
    await escalateButton(page).click();
    await expect(levelPicker(page).getByRole("radio")).toHaveCount(2);
    await expect(
      levelPicker(page).getByLabel("DBA leads (Level 3 of 4)"),
    ).toHaveCount(0);

    await levelPicker(page).getByLabel("Level 4 of 4").check();
    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "The policy is now paging Level 4 of 4: Morgan Chen.",
      NOT_PAGED_AGAIN,
    ]);
    expect(
      (await passOnPosts(page)).map((request: RecordedApiRequest) => {
        return request.body;
      }),
    ).toEqual([
      { escalateTo: { [PASS_ON_RUN_ID]: DBA_LEADS_LEVEL_ID } },
      { escalateTo: { [PASS_ON_RUN_ID]: LEVEL_4_ID } },
    ]);
  });

  test("on a 390px phone, in the dark theme, the levels fit and each place stays on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=levels&theme=dark",
    );

    await escalateButton(page).click();
    await expect(levelPicker(page)).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    // A place's spaces are spaces no line breaks at: "(Level 3 of 4)" whole.
    const label: string = await levelPicker(page)
      .getByLabel("DBA leads (Level 3 of 4)")
      .evaluate((input: Element): string => {
        return (input as HTMLInputElement).labels![0]!.textContent || "";
      });
    expect(label).toBe(
      `DBA leads (Level${NO_BREAK_SPACE}3${NO_BREAK_SPACE}of${NO_BREAK_SPACE}4)`,
    );

    await screenshotElement(
      escalateDialog(page),
      "escalate-dialog-levels-dark-mobile",
    );
  });

  /*
   * ?passOn=levels-two: two policies page the viewer about the record, each
   * with levels of its own after theirs - Payments escalation's Level 3 named
   * at length. Each policy's levels sit right over that policy's sentence,
   * which names no policy (the levels' label does), and on a phone a level's
   * name that wraps keeps its radio whole, by its first line.
   */
  test("two policies: each policy's levels over its own sentence, and a long level's radio whole on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(
      page,
      INCIDENT_PAGE,
      "paged=incident&state=created&passOn=levels-two",
    );

    await escalateButton(page).click();

    const picks: Locator =
      escalateDialog(page).getByTestId("pass-on-level-pick");

    await expect(picks).toHaveCount(2);
    await expect(
      picks.nth(0).getByRole("radiogroup", {
        name: "Checkout on-call: escalate to",
      }),
    ).toBeVisible();
    await expect(
      picks.nth(1).getByRole("radiogroup", {
        name: "Payments escalation: escalate to",
      }),
    ).toBeVisible();
    await expect(picks.nth(0).locator("p")).toHaveText(
      "This will immediately page Platform leads (Level 2 of 4), without waiting.",
    );
    await expect(picks.nth(1).locator("p")).toHaveText(
      "This will immediately page Payments on-call (Level 2 of 3), without waiting.",
    );

    const longLevel: Locator = picks
      .nth(1)
      .getByLabel(
        "Payments platform engineering managers, EU and US regions (Level 3 of 3)",
      );

    await longLevel.check();

    await expect(picks.nth(1).locator("p")).toHaveText(
      "This will immediately page Payments platform engineering managers, EU and US regions (Level 3 of 3), without waiting. It skips Payments on-call (Level 2 of 3).",
    );
    // A screen reader hears it too: each group is described by its sentence.
    await expect(
      picks.nth(1).getByRole("radiogroup", {
        name: "Payments escalation: escalate to",
      }),
    ).toHaveAccessibleDescription(
      "This will immediately page Payments platform engineering managers, EU and US regions (Level 3 of 3), without waiting. It skips Payments on-call (Level 2 of 3).",
    );
    await expect(picks.nth(1).locator("p")).toHaveAttribute(
      "aria-live",
      "polite",
    );
    // The first policy's sentence is its own, and stays as it was.
    await expect(picks.nth(0).locator("p")).toHaveText(
      "This will immediately page Platform leads (Level 2 of 4), without waiting.",
    );

    /*
     * The long name wraps onto two lines beside its radio, which keeps its
     * 16 pixels and sits by the name's first line - not squeezed to a dot
     * halfway down both. Read once Tailwind has styled the dialog.
     */
    const label: Locator = picks
      .nth(1)
      .locator("label")
      .filter({ hasText: "Payments platform engineering managers" });

    await expect
      .poll(
        async (): Promise<string> => {
          const [radio, text] = await boxesInOneFrame([longLevel, label]);
          const lines: number = Math.round(text!.height / 24);

          return JSON.stringify({
            width: Math.round(radio!.width),
            height: Math.round(radio!.height),
            byFirstLine:
              radio!.y >= text!.y && radio!.y + radio!.height <= text!.y + 24,
            lines: lines,
          });
        },
        { timeout: 10000 },
      )
      .toBe(
        JSON.stringify({ width: 16, height: 16, byFirstLine: true, lines: 2 }),
      );

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(escalateDialog(page), "escalate-dialog-levels-two");

    await escalateDialog(page)
      .getByTestId("modal-footer-submit-button")
      .click();

    await expect(escalateDialog(page).getByTestId("modal-title")).toHaveText(
      "Incident escalated",
    );
    expect(await dialogLines(page, "pass-on-answer")).toEqual([
      "Checkout on-call: The policy is now paging Platform leads (Level 2 of 4): Sam Lee and Priya Patel.",
      "Payments escalation: The policy is now paging Payments platform engineering managers, EU and US regions (Level 3 of 3): Ana Lopez.",
      NOT_PAGED_AGAIN,
    ]);

    // Only the later level picked is sent, for its own run.
    const posts: Array<RecordedApiRequest> = await passOnPosts(page);
    expect(posts).toHaveLength(1);
    expect(posts[0]!.body).toEqual({
      escalateTo: { [uuid("73000000", 2)]: uuid("74100000", 3) },
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * The record's channel card: who is in its channel, Join channel, Add people
 * ---------------------------------------------------------------------------
 *
 * The customer: "if all users leave a private channel, can someone re-enter
 * or invite others without requiring assistance from a Slack workspace
 * admin?" A record with a channel of its own shows a card beside its call:
 * the channel, the people in it, and - for somebody who may edit the record -
 * Join channel and Add people, which have the OneUptime app invite them.
 * The fixture answers GET /workspace-channel-members (?members=) and POST
 * .../add; Maya Chen is the viewer.
 */

const MAYA_ID: string = uuid("80000000", 1);
const SAM_ID: string = uuid("80000000", 2);
const ALEX_ID: string = uuid("80000000", 4);

function channelCard(page: Page): Locator {
  return page.getByTestId("record-channel-members-card");
}

async function channelAdds(
  page: Page,
): Promise<Array<Record<string, unknown>>> {
  return page.evaluate((): Array<Record<string, unknown>> => {
    return JSON.parse(
      JSON.stringify(
        (
          window as unknown as {
            __eventOverviewFixture: {
              channelAdds: Array<Record<string, unknown>>;
            };
          }
        ).__eventOverviewFixture.channelAdds,
      ),
    ) as Array<Record<string, unknown>>;
  });
}

test.describe("the record's channel card", () => {
  test("no channel of its own: no card, and nothing asked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    await expect(channelCard(page)).toHaveCount(0);
    expect(
      await apiRequestsTo(
        page,
        `/workspace-channel-members/incident/${INCIDENT_ID}`,
      ),
    ).toHaveLength(0);
  });

  test("an incident's Slack channel: who is in it, and Join channel for a viewer who is not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openReady(page, INCIDENT_PAGE, "channels=slack");

    const card: Locator = channelCard(page);
    await expect(card.getByTestId("record-channel-person-name")).toHaveText([
      "Jordan Patel",
      "Priya from Support",
      "Sam Rivera",
    ]);
    await expect(card.getByTestId("record-channel-meta")).toHaveText(
      "Private channel · 3 people",
    );
    await expect(card.getByTestId("record-channel-name")).toHaveAttribute(
      "href",
      SLACK_CHANNEL_URL,
    );
    await expect(card.getByTestId("record-channel-not-in")).toHaveText(
      "You're not in this channel.",
    );
    await expect(card.getByTestId("record-channel-join")).toBeVisible();
    await expect(card.getByTestId("record-channel-add-people")).toBeVisible();
    expect(
      await apiRequestsTo(
        page,
        `/workspace-channel-members/incident/${INCIDENT_ID}`,
      ),
    ).toHaveLength(1);

    await screenshotElement(card, "incident-channel-card");
  });

  test("an incident's Mattermost channel: who is in it, as Mattermost words it, with Join channel and Add people", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openReady(page, INCIDENT_PAGE, "channels=mattermost");

    const card: Locator = channelCard(page);
    await expect(card.getByTestId("record-channel-person-name")).toHaveText([
      "Jordan Patel",
      "Priya from Support",
      "Sam Rivera",
    ]);
    await expect(card.getByTestId("record-channel-name")).toHaveText(
      "incident-1042-checkout-latency",
    );
    await expect(card.getByTestId("record-channel-name")).toHaveAttribute(
      "title",
      "Open in Mattermost",
    );
    await expect(card.getByTestId("record-channel-meta")).toHaveText(
      "Private channel · 3 people",
    );
    await expect(card.getByTestId("record-channel-join")).toBeVisible();
    await expect(card.getByTestId("record-channel-add-people")).toBeVisible();

    await screenshotElement(card, "incident-channel-card-mattermost");
  });

  test("Mattermost: Join channel and Add people go to its channel, and what they say names Mattermost", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1400 });
    await openReady(page, INCIDENT_PAGE, "channels=mattermost&members=empty");

    const card: Locator = channelCard(page);

    await card.getByTestId("record-channel-join").click();
    await expect(card.getByTestId("record-channel-join-result")).toContainText(
      "You're in the channel now.",
    );
    await expect(
      card.getByRole("link", { name: "Open in Mattermost" }),
    ).toHaveAttribute("href", MATTERMOST_CHANNEL_URL);
    await expect(card.getByTestId("record-channel-person-you")).toBeVisible();

    await card.getByTestId("record-channel-add-people").click();

    const dialog: Locator = page.getByRole("dialog", { name: "Add people" });
    await dialog.getByRole("option", { name: /Sam Rivera/ }).click();
    await expect(dialog.getByTestId("people-search-notice-done")).toHaveText(
      "Added Sam Rivera.",
    );

    await dialog.getByRole("option", { name: /Alex Kim/ }).click();
    await expect(dialog.getByRole("alert")).toContainText(
      "OneUptime can't find Alex Kim in Mattermost",
    );

    expect(await channelAdds(page)).toEqual([
      {
        channelId: "c0acme0mattermost000000001",
        userIds: [MAYA_ID],
        teamIds: [],
      },
      {
        channelId: "c0acme0mattermost000000001",
        userIds: [SAM_ID],
        teamIds: [],
      },
      {
        channelId: "c0acme0mattermost000000001",
        userIds: [ALEX_ID],
        teamIds: [],
      },
    ]);
  });

  test("Mattermost: what a channel that can take nobody says names Mattermost, and where to connect it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "channels=mattermost&members=not-connected",
    );

    const state: Locator = channelCard(page).getByTestId(
      "record-channel-state",
    );

    await expect(state).toContainText(
      "Mattermost isn't connected to this project.",
    );
    await expect(
      state.getByRole("link", { name: "Connect Mattermost" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/settings/mattermost-integration`,
    );
  });

  test("everybody left the private channel: Join channel lets the viewer back in", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack&members=empty");

    const card: Locator = channelCard(page);
    await expect(card.getByTestId("record-channel-nobody")).toHaveText(
      "Nobody is in this channel.",
    );
    await screenshotElement(card, "incident-channel-card-empty");

    await card.getByTestId("record-channel-join").click();

    await expect(card.getByTestId("record-channel-join-result")).toContainText(
      "You're in the channel now.",
    );
    await expect(card.getByTestId("record-channel-person-you")).toBeVisible();
    await expect(card.getByTestId("record-channel-join")).toHaveCount(0);
    expect(await channelAdds(page)).toEqual([
      { channelId: "C0ACME0001", userIds: [MAYA_ID], teamIds: [] },
    ]);

    await screenshotElement(card, "incident-channel-card-joined");
  });

  test("Add people adds a person at once, and says who Slack does not know", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1400 });
    await openReady(page, INCIDENT_PAGE, "channels=slack&members=empty");

    const card: Locator = channelCard(page);
    await card.getByTestId("record-channel-add-people").click();

    const dialog: Locator = page.getByRole("dialog", { name: "Add people" });
    await expect(dialog.getByRole("option").first()).toBeVisible();

    await dialog.getByRole("option", { name: /Sam Rivera/ }).click();
    await expect(card.getByTestId("record-channel-person-name")).toHaveText([
      "Sam Rivera",
    ]);
    await expect(
      dialog.getByRole("option", { name: /Sam Rivera/ }),
    ).toHaveCount(0);
    // Said where the pick was made, too.
    await expect(dialog.getByTestId("people-search-notice-done")).toHaveText(
      "Added Sam Rivera.",
    );

    await dialog.getByRole("option", { name: /Alex Kim/ }).click();
    await expect(dialog.getByRole("alert")).toContainText(
      "OneUptime can't find Alex Kim in Slack",
    );

    expect(await channelAdds(page)).toEqual([
      { channelId: "C0ACME0001", userIds: [SAM_ID], teamIds: [] },
      { channelId: "C0ACME0001", userIds: [ALEX_ID], teamIds: [] },
    ]);

    await screenshotElement(
      page.locator("body"),
      "incident-channel-card-add-people",
    );
  });

  test("without permission to edit the incident: who to ask, and no buttons", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack&members=readonly");

    const card: Locator = channelCard(page);
    await expect(card.getByTestId("record-channel-ask")).toHaveText(
      "You're not in this channel. Ask someone who can edit this incident to add you.",
    );
    await expect(card.getByTestId("record-channel-join")).toHaveCount(0);
    await expect(card.getByTestId("record-channel-add-people")).toHaveCount(0);
  });

  test("a channel the OneUptime app was removed from says so, and how to let it back in", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack&members=unreachable");

    await expect(
      channelCard(page).getByTestId("record-channel-state"),
    ).toContainText("/invite @OneUptime");
    await expectNoErrorStates(page);
  });

  test("a Microsoft Teams channel says who can open it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=teams");

    const card: Locator = channelCard(page);
    await expect(card.getByTestId("record-channel-teams-note")).toHaveText(
      "Everyone in Checkout SRE can open the channel.",
    );
    await expect(card.getByTestId("record-channel-add-people")).toHaveCount(0);
    await expect(page.getByText("Microsoft Teams Channel")).toBeVisible();
  });

  test("a private Microsoft Teams channel says it is private once, then who adds people", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=teams&teamsPrivate=1");

    const card: Locator = channelCard(page);
    await expect(card.getByTestId("record-channel-meta")).toHaveText(
      "Private channel",
    );
    await expect(card.getByTestId("record-channel-teams-note")).toHaveText(
      "Only its members can open it. Its owners add people in Microsoft Teams.",
    );
  });

  for (const channelPage of [
    { eventPage: ALERT_PAGE, recordType: "alert" },
    {
      eventPage: SCHEDULED_MAINTENANCE_PAGE,
      recordType: "scheduled-maintenance",
    },
    { eventPage: INCIDENT_EPISODE_PAGE, recordType: "incident-episode" },
    { eventPage: ALERT_EPISODE_PAGE, recordType: "alert-episode" },
  ]) {
    test(`the ${channelPage.recordType} page has it too`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, channelPage.eventPage, "channels=slack");

      await expect(
        channelCard(page).getByTestId("record-channel-person-name"),
      ).toHaveText(["Jordan Patel", "Priya from Support", "Sam Rivera"]);
      expect(
        await apiRequestsTo(
          page,
          `/workspace-channel-members/${channelPage.recordType}/${
            new URL(page.url()).pathname.split("/").pop() || ""
          }`,
        ),
      ).not.toHaveLength(0);
    });
  }

  test("a phone shows the card without sideways scrolling", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE, "channels=slack,slack2,teams");

    await expect(channelCard(page).getByTestId("record-channel")).toHaveCount(
      3,
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(channelCard(page), "incident-channel-card-mobile");
  });

  /*
   * The UI review's polish: the buttons in the narrow column, what each pick
   * in Add people came to, the card's own words when a read fails, the next
   * step when Slack was taken off the project, and the keyboard after a join.
   */
  test("in the narrow column of a 1280px screen, Join channel and Add people each fill a row; on a phone they share one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openReady(page, INCIDENT_PAGE, "channels=slack");

    const actions: Locator = channelCard(page).getByTestId(
      "record-channel-actions",
    );
    const join: Locator = actions.getByTestId("record-channel-join");
    const addPeople: Locator = actions.getByTestId("record-channel-add-people");

    await expect(addPeople).toBeVisible();

    const [row, joinBox, addBox] = await boxesInOneFrame([
      actions,
      join,
      addPeople,
    ]);

    // Stacked, each as wide as the column - not two ragged ends.
    expect(addBox!.y).toBeGreaterThan(joinBox!.y);
    expect(Math.abs(joinBox!.x - row!.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(addBox!.x - row!.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(joinBox!.width - row!.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(addBox!.width - row!.width)).toBeLessThanOrEqual(1);
    await screenshotElement(channelCard(page), "incident-channel-card-1280");

    // A phone's full-width card has room for both, side by side.
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(async () => {
      const [phoneJoin, phoneAdd] = await boxesInOneFrame([join, addPeople]);

      expect(Math.abs(phoneJoin!.y - phoneAdd!.y)).toBeLessThanOrEqual(1);
    }).toPass();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("the video call card above it reads in lines in that column, its button under the words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openReady(page, INCIDENT_PAGE, "channels=slack");

    const empty: Locator = page.getByTestId("event-video-calls-empty");
    const title: Locator = empty.getByText("No call yet");
    const start: Locator = empty.getByTestId("event-video-call-start");

    await expect(start).toBeVisible();

    // Before, a row with the button beside it left the words a word a line.
    const [titleBox, startBox] = await boxesInOneFrame([title, start]);
    const lineHeight: number = await title.evaluate(
      (element: Element): number => {
        return parseFloat(window.getComputedStyle(element).lineHeight);
      },
    );

    expect(titleBox!.height).toBeLessThan(lineHeight * 1.5);
    expect(startBox!.y).toBeGreaterThan(titleBox!.y + titleBox!.height);
  });

  test("a team picked in Add people: how many were added, and everyone Slack does not know, in one sentence", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1400 });
    await openReady(
      page,
      INCIDENT_PAGE,
      "channels=slack&members=empty&unknown=alex,jordan",
    );

    await channelCard(page).getByTestId("record-channel-add-people").click();

    const dialog: Locator = page.getByRole("dialog", { name: "Add people" });
    await dialog.getByRole("option", { name: /Checkout SRE/ }).click();

    await expect(dialog.getByTestId("people-search-notice-done")).toHaveText(
      "Added 2 people from Checkout SRE.",
    );
    await expect(dialog.getByRole("alert")).toHaveText(
      "OneUptime can't find Jordan Patel and Alex Kim in Slack: their accounts aren't connected, and no Slack account has their email address. Ask them to connect Slack in User Settings.",
    );
    expect(await channelAdds(page)).toEqual([
      { channelId: "C0ACME0001", userIds: [], teamIds: [uuid("81000000", 1)] },
    ]);
    await screenshotElement(dialog, "incident-channel-card-add-team");
  });

  test("a read that fails is said in the card's own words, with Try again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack&fail=channel-members");

    const box: Locator = channelCard(page).getByTestId(
      "record-channel-read-error",
    );

    await expect(box.getByRole("alert")).toHaveText(
      "Could not read who is in this channel. Slack could not be reached.",
    );
    await expect(channelCard(page).getByText("Refresh?")).toHaveCount(0);

    const reads: number = (
      await apiRequestsTo(
        page,
        `/workspace-channel-members/incident/${INCIDENT_ID}`,
      )
    ).length;

    await box.getByRole("button", { name: "Try again" }).click();

    await expect(async () => {
      expect(
        await apiRequestsTo(
          page,
          `/workspace-channel-members/incident/${INCIDENT_ID}`,
        ),
      ).toHaveLength(reads + 1);
    }).toPass();
  });

  test("Slack taken off the project: Connect Slack goes to the project's Slack settings", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "channels=slack&members=not-connected",
    );

    const state: Locator = channelCard(page).getByTestId(
      "record-channel-state",
    );

    await expect(state).toContainText("Slack isn't connected to this project.");
    await expect(
      state.getByRole("link", { name: "Connect Slack" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/settings/slack-integration`,
    );
  });

  test("the command that lets the app back in reads as a command", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack&members=unreachable");

    const command: Locator = channelCard(page).locator("code");

    await expect(command).toHaveText("/invite @OneUptime");
    await expect(command).toHaveAttribute("dir", "ltr");
  });

  test("Join channel from the keyboard leaves focus on Open in Slack, the next step", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "channels=slack");

    const card: Locator = channelCard(page);

    await card.getByTestId("record-channel-join").focus();
    await page.keyboard.press("Enter");

    const open: Locator = card.getByTestId("record-channel-open-after-join");

    await expect(open).toBeFocused();
    await expect(open).toHaveAttribute("href", SLACK_CHANNEL_URL);
    await expect(card.getByTestId("record-channel-join")).toHaveCount(0);

    await page.keyboard.press("Tab");
    await expect(card.getByTestId("record-channel-add-people")).toBeFocused();
  });
});

/*
 * ---------------------------------------------------------------------------
 * Who Was Told (#7075)
 * ---------------------------------------------------------------------------
 * Who OneUptime told about an incident or an alert, by what, and what
 * failed, as it happened: the card beside the record's details, read from
 * GET /who-was-told/<incident|alert>/<id>, which the fixture answers with
 * the real buildWhoWasTold over the record's on-call run, its steps and its
 * notification logs (Fixture.js, "Who was told").
 */

function whoWasToldCard(page: Page): Locator {
  return card(page, "Who Was Told");
}

// A person's or a channel's two lines: how it was reached, then by what and when.
function whoWasToldLines(row: Locator): Locator {
  return row.locator(":scope > div > p");
}

// What a line folds under Show details, in order: each one's kind and status.
async function whoWasToldDetails(row: Locator): Promise<Array<string>> {
  return row
    .getByTestId("who-was-told-details")
    .locator(":scope > li")
    .evaluateAll((items: Array<Element>): Array<string> => {
      return items.map((item: Element): string => {
        return `${item.getAttribute("data-testid")}: ${item.getAttribute("data-status")}`;
      });
    });
}

test.describe("Who Was Told (#7075)", () => {
  test("an incident: whom its policy paged and by what, who acknowledged, the level that paged nobody, the channel and the subscribers", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1400 });
    await openReady(page, INCIDENT_PAGE);

    const told: Locator = whoWasToldCard(page);

    await expect(told.getByTestId("who-was-told-summary")).toHaveText(
      "OneUptime told 1 person and posted to 1 channel. Sam Rivera acknowledged it 3 minutes after the first page.",
    );

    // One line per person: how the page reached them, by what, and where they stand.
    const person: Locator = told.getByTestId("who-was-told-person");
    await expect(person).toHaveCount(1);
    await expect(person).toHaveAttribute("data-status", "Acknowledged");
    await expect(person.getByTestId("pill-text")).toHaveText("Acknowledged");
    await expect(person).toContainText("Sam Rivera");
    await expect(whoWasToldLines(person)).toHaveText([
      "Paged by Checkout primary on-call · Level 1 · Schedule EU days",
      "SMS, Push notification · Sep 14, 6:04 PM",
    ]);

    // Folded under it, in order of time: the page, then each notification.
    await person.getByTestId("who-was-told-details-toggle").click();
    expect(await whoWasToldDetails(person)).toEqual([
      "who-was-told-page: Acknowledged",
      "who-was-told-notification: Delivered",
      "who-was-told-notification: Sent",
    ]);
    await expect(person.getByTestId("who-was-told-notification")).toHaveText(
      [
        "Sep 14, 6:01 PM SMS Delivered",
        "Sep 14, 6:01 PM Push notification Success",
      ],
      { useInnerText: true },
    );

    // The level that reached nobody, and why, as the on-call logs say it.
    const notPaged: Locator = told.getByTestId("who-was-told-not-paged");
    await expect(notPaged).toHaveCount(1);
    await expect(notPaged.getByTestId("who-was-told-reason")).toHaveText(
      "Nobody was on call in schedule EU nights.",
    );
    await expect(notPaged.getByTestId("pill-text")).toHaveText("Not paged");
    await expect(notPaged).toContainText(
      "Paged by Checkout primary on-call · Level 2 · Schedule EU nights · Sep 14, 6:01 PM",
    );

    // The channel the incident was posted to.
    const channel: Locator = told.getByTestId("who-was-told-channel");
    await expect(channel).toHaveCount(1);
    await expect(channel).toHaveAttribute("data-status", "Told");
    await expect(channel.getByTestId("pill-text").first()).toHaveText(
      "Notified",
    );
    await expect(channel).toContainText("#checkout-incidents");
    await expect(whoWasToldLines(channel)).toHaveText([
      "Slack · Sep 14, 6:01 PM",
    ]);

    // Its status pages' subscribers: counted, never listed.
    const subscribers: Locator = told.getByTestId("who-was-told-subscribers");
    await expect(subscribers).toHaveAttribute("data-status", "Success");
    await expect(subscribers.getByTestId("pill-text")).toHaveText("Notified");
    await expect(subscribers).toContainText("1,284 notifications sent");

    // Every notification is on the incident's Notification Logs.
    await expect(told.getByTestId("who-was-told-logs-link")).toHaveAttribute(
      "href",
      `${INCIDENT_PATH}/notification-logs`,
    );
    expect(
      await apiRequestsTo(page, `/who-was-told/incident/${INCIDENT_ID}`),
    ).not.toHaveLength(0);

    await screenshotElement(told, "incident-who-was-told");
  });

  test("an alert: whom its policy paged, by push and a phone call, and how soon they acknowledged", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1400 });
    await openReady(page, ALERT_PAGE);

    const told: Locator = whoWasToldCard(page);

    await expect(told.getByTestId("who-was-told-summary")).toHaveText(
      "OneUptime told 1 person. Alex Kim acknowledged it 100 seconds after the first page.",
    );

    const person: Locator = told.getByTestId("who-was-told-person");
    await expect(person).toHaveCount(1);
    await expect(person).toHaveAttribute("data-status", "Acknowledged");
    await expect(person).toContainText("Alex Kim");
    await expect(whoWasToldLines(person)).toHaveText([
      "Paged by Payments on-call · Level 1",
      "Push notification, Phone call · Sep 14, 6:08 PM",
    ]);

    // Nothing else was told: no level that paged nobody, no channel, and an alert has no subscribers.
    await expect(
      told.getByTestId("who-was-told-not-paged-section"),
    ).toHaveCount(0);
    await expect(told.getByTestId("who-was-told-channels")).toHaveCount(0);
    await expect(told.getByTestId("who-was-told-subscribers")).toHaveCount(0);

    await expect(told.getByTestId("who-was-told-logs-link")).toHaveAttribute(
      "href",
      `${ALERT_PATH}/notification-logs`,
    );
    expect(
      await apiRequestsTo(page, `/who-was-told/alert/${ALERT_ID}`),
    ).not.toHaveLength(0);
  });

  test("before anybody acknowledges it (?state=created): the page went out, and nobody is said to have acknowledged it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=created", [
      "Rolling checkout-api back to 2026.09.14-1",
    ]);

    const told: Locator = whoWasToldCard(page);

    await expect(told.getByTestId("who-was-told-summary")).toHaveText(
      "OneUptime told 1 person and posted to 1 channel.",
    );

    const person: Locator = told.getByTestId("who-was-told-person");
    await expect(person).toHaveAttribute("data-status", "Told");
    await expect(person.getByTestId("pill-text")).toHaveText("Notified");
    // When it reached them, not when they answered: nobody has.
    await expect(whoWasToldLines(person)).toHaveText([
      "Paged by Checkout primary on-call · Level 1 · Schedule EU days",
      "SMS, Push notification · Sep 14, 6:01 PM",
    ]);
  });

  test("a page OneUptime AI holds (?hold=1) has told nobody yet, and the card says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "hold=1", [
      "Rolling checkout-api back to 2026.09.14-1",
    ]);

    const told: Locator = whoWasToldCard(page);

    await expect(told.getByTestId("who-was-told-summary")).toHaveText(
      "Nobody has been told about this incident yet.",
    );
    await expect(told.getByTestId("who-was-told-person")).toHaveCount(0);

    // The held run, under Not paged, says why in its own words.
    const run: Locator = told.getByTestId("who-was-told-run");
    await expect(run).toHaveCount(1);
    await expect(run).toContainText("Checkout primary on-call");
    await expect(run.getByTestId("pill-text")).toHaveText("Waiting");
    await expect(run.getByTestId("who-was-told-reason")).toHaveText(
      "Waiting for OneUptime AI. Paging starts Mon 18:31 (UTC) unless it resolves this.",
    );
  });

  test("?fail=who-was-told: the card says it could not read who was told, and Try again reads it again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "fail=who-was-told");

    const told: Locator = whoWasToldCard(page);

    await expect(told.getByTestId("who-was-told-error")).toHaveText(
      "Couldn't read who was told. The notification logs could not be read.",
    );

    /*
     * Read as the page opens, and once more when the AI report arrives and
     * refreshes the feed: the card reads again whenever the page does.
     */
    await expect(
      hero(page).getByText(INCIDENT_TLDR, { exact: true }),
    ).toBeVisible({
      timeout: 30000,
    });
    await expect
      .poll(async (): Promise<number> => {
        return (
          await apiRequestsTo(page, `/who-was-told/incident/${INCIDENT_ID}`)
        ).length;
      })
      .toBe(2);

    await told.getByTestId("who-was-told-try-again").click();

    await expect
      .poll(async (): Promise<number> => {
        return (
          await apiRequestsTo(page, `/who-was-told/incident/${INCIDENT_ID}`)
        ).length;
      })
      .toBe(3);
    await expect(told.getByTestId("who-was-told-error")).toHaveText(
      "Couldn't read who was told. The notification logs could not be read.",
    );
  });
});

/*
 * ---------------------------------------------------------------------------
 * Screenshots (pinned clock, synthetic data)
 * ---------------------------------------------------------------------------
 */

test.describe("screenshots", () => {
  for (const eventPage of EVENT_PAGES) {
    test(`${eventPage.name} full page`, async ({ page }: { page: Page }) => {
      await openReady(page, eventPage);
      await expect(sideMenu(page)).toBeVisible();
      await expect(card(page, eventPage.feed)).toBeVisible();
      await expectNoErrorStates(page);
      await page.mouse.move(0, 0);
      await screenshot(page, eventPage.name);
    });
  }

  test("incident AI investigation card", async ({ page }: { page: Page }) => {
    await openAiReady(page, INCIDENT_PAGE);
    await page.mouse.move(0, 0);
    await screenshotElement(investigationCard(page), "incident-ai-report");
  });

  // A public note, written at the top of the feed.
  test("a note being written in the incident's feed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);
    const composer: Locator = await openFeedNote(page, INCIDENT_PUBLIC_NOTE);
    await page.keyboard.type("We have rolled back the deploy.");
    await expect(
      composer.getByTestId("incident-public-note-audience"),
    ).toBeVisible();
    await expect(composer.getByTestId("note-draft-saved")).toBeVisible();
    await page.mouse.move(0, 0);
    await screenshot(page, "incident-feed-public-note", { fullPage: false });

    await composer.getByTestId("note-template-menu-button").click();
    await expect(page.getByTestId("note-template-menu")).toBeVisible();
    await screenshot(page, "incident-feed-public-note-templates", {
      fullPage: false,
    });
  });

  // Every state of the card, for review: one flat card in each.
  test("AI investigation card states", async ({ page }: { page: Page }) => {
    const states: ReadonlyArray<{ file: string; state: CardState }> = [
      { file: "ai-card-running", state: CARD_STATES[3]! },
      { file: "ai-card-running-clusters", state: CARD_STATES[4]! },
      { file: "ai-card-queued", state: CARD_STATES[5]! },
      { file: "ai-card-failed", state: CARD_STATES[6]! },
      { file: "ai-card-pending", state: CARD_STATES[7]! },
      { file: "ai-card-none", state: CARD_STATES[8]! },
      { file: "ai-card-waiting", state: CARD_STATES[11]! },
      { file: "ai-card-retrying", state: CARD_STATES[13]! },
      {
        file: "ai-card-failed-dark",
        state: {
          name: "failed, dark",
          query: "ai=failed&theme=dark",
          badge: "Did not finish",
        },
      },
      {
        file: "ai-card-waiting-viewer",
        state: {
          name: "waiting, for a viewer",
          query: "ai=waiting-viewer",
          badge: "Waiting",
        },
      },
      { file: "ai-card-clusters", state: CARD_STATES[1]! },
      {
        file: "ai-card-dark",
        state: { name: "dark", query: "theme=dark", badge: "Completed" },
      },
    ];

    for (const { file, state } of states) {
      await openCardState(page, state);
      await page.mouse.move(0, 0);
      await screenshotElement(investigationCard(page), file);
    }
  });

  // The same one card with a conversation in it, in each thing a thread holds.
  test("AI investigation card with a conversation", async ({
    page,
  }: {
    page: Page;
  }) => {
    const states: ReadonlyArray<{ file: string; state: CardState }> = [
      {
        file: "ai-card-conversation-answered",
        state: {
          name: "answered",
          query: "thread=answered",
          badge: "Completed",
        },
      },
      {
        file: "ai-card-conversation-none-answered",
        state: {
          name: "answered with nothing investigated",
          query: "ai=none&thread=answered",
          badge: "Not investigated",
        },
      },
      {
        file: "ai-card-conversation-working",
        state: {
          name: "working",
          query: "ai=none&thread=working",
          badge: "Not investigated",
        },
      },
      {
        file: "ai-card-conversation-approval",
        state: {
          name: "approval",
          query: "ai=running&thread=approval",
          badge: "Investigating…",
        },
      },
      {
        file: "ai-card-conversation-error",
        state: {
          name: "error",
          query: "ai=failed&thread=error",
          badge: "Did not finish",
        },
      },
      {
        file: "ai-card-conversation-crowded",
        state: {
          name: "crowded",
          query: "ai=none&thread=crowded",
          badge: "Not investigated",
        },
      },
      {
        file: "ai-card-conversation-dark",
        state: {
          name: "dark",
          query: "theme=dark&thread=answered",
          badge: "Completed",
        },
      },
    ];

    for (const { file, state } of states) {
      await openCardState(page, state);
      await expect(thread(page)).toBeVisible();
      await page.mouse.move(0, 0);
      await screenshotElement(investigationCard(page), file);
    }
  });

  test("AI investigation card with a conversation on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });

    for (const { file, query, badge } of [
      {
        file: "ai-card-conversation-mobile",
        query: "ai=none&thread=answered",
        badge: "Not investigated",
      },
      {
        file: "ai-card-none-mobile",
        query: "ai=none",
        badge: "Not investigated",
      },
    ]) {
      await openCardState(page, { name: file, query, badge });
      await expect(composerBox(page)).toBeVisible();
      await page.mouse.move(0, 0);
      await screenshotElement(investigationCard(page), file);
    }
  });

  test.describe("AI report close-ups", () => {
    // Close-ups of one column read better at twice the density.
    test.use({ deviceScaleFactor: 2 });

    test("header summary with a rejected verdict", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, INCIDENT_PAGE, "verdict=rejected");
      await expect(
        hero(page).getByText("Rejected by a responder", { exact: true }),
      ).toBeVisible();
      await page.mouse.move(0, 0);
      await screenshotElement(hero(page), "incident-header-ai-verdict");
    });

    test("header summary with a long TL;DR", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, INCIDENT_PAGE, "tldr=long");
      await expect(
        hero(page).getByText(INCIDENT_LONG_TLDR, { exact: true }),
      ).toBeVisible();
      await page.mouse.move(0, 0);
      await screenshotElement(hero(page), "incident-header-ai-summary");
    });

    test("summary, references, evidence and activity", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openAiReady(page, INCIDENT_PAGE);
      await page.mouse.move(0, 0);

      await screenshotBetween(
        page,
        investigationCard(page).getByRole("heading", {
          level: 2,
          name: "OneUptime AI",
          exact: true,
        }),
        reportSection(page),
        "ai-report-summary",
      );

      // Hover state on a resolved reference; its title names the incident.
      const reference: Locator = referenceLink(summarySection(page), "#1017");
      await reference.hover();
      await expect(reference).toHaveAttribute(
        "title",
        "#1017 · Checkout API p95 latency above 2s · Resolved",
      );
      await screenshotElement(summarySection(page), "ai-report-references");
      await page.mouse.move(0, 0);

      // The collapsed section as the page first shows it.
      await expect(detailsToggle(page)).toHaveAttribute(
        "aria-expanded",
        "false",
      );
      await screenshotElement(investigationDetails(page), "ai-report-details");

      const details: Locator = await expandEvidence(page, "C1");
      await expectRowsLoaded(details);
      await expect(
        details.getByRole("button", { name: /^#1017 · / }),
      ).toBeVisible();
      await page.mouse.move(0, 0);
      await screenshotElement(investigationDetails(page), "ai-report-evidence");

      await detailsTab(page, "Activity").click();
      await expect(detailsPanel(page, "Activity")).toBeVisible();
      await page.mouse.move(0, 0);
      await screenshotElement(investigationDetails(page), "ai-report-activity");
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * The linked infrastructure an investigation read, and its follow-up check
 * (?linked=, issues #4786 and #4787)
 * ---------------------------------------------------------------------------
 *
 * An investigation's activity says what it read about the infrastructure its
 * incident or alert is linked to. When an alert opens on that
 * infrastructure after the first analysis, OneUptime AI checks the incident
 * again: the live run says so in its heading, its report leads with the
 * server's "Checked again" line above the Summary, and the feed's entry
 * says "OneUptime AI checked again" with the reason, apart from the first
 * analysis below it. The evidence of the infrastructure tools reads in
 * words.
 */

const LINKED_LINE: string =
  "Read 2 open or recent alerts on host checkout-api-7f9c, Docker host checkout-api-7f9c, Kubernetes cluster prod-eks-eu-west-1 and 2 more";
const FOLLOW_UP_ACTIVITY_LINE: string =
  "Checking again: alert #318 opened on host checkout-api-7f9c after the first analysis";
const FOLLOW_UP_LEAD_TEXT: string =
  "Checked again after alert #318 opened on host checkout-api-7f9c, 3 minutes after this incident was declared: High CPU on checkout-api-7f9c.";
const FOLLOW_UP_FEED_LEAD: string =
  "OneUptime AI checked again after alert #318 opened on host checkout-api-7f9c, 3 minutes after this incident was declared: High CPU on checkout-api-7f9c.";
const FIRST_ANALYSIS_FEED_LEAD: string =
  "OneUptime AI posted a root cause analysis";
const FOLLOW_UP_TLDR_START: string = "Alert #318 does not change the analysis";

function liveInvestigation(page: Page): Locator {
  return page.getByRole("region", { name: "Live investigation" });
}

function followUpLead(page: Page): Locator {
  return investigationCard(page).getByTestId("investigation-report-lead");
}

// The words of each step the live run draws, in order.
async function stepTexts(page: Page): Promise<Array<string>> {
  return liveInvestigation(page)
    .getByTestId("activity-step-text")
    .evaluateAll((elements: Array<Element>): Array<string> => {
      return elements.map((element: Element): string => {
        return (element.textContent || "").trim();
      });
    });
}

/*
 * Where the first line of an element's text sits, in document coordinates
 * - the box of its first character - and the document boxes of the
 * elements it is held to, read in one frame: [the line's, ...theirs]. Read
 * apart, the line and a box beside it come from two moments.
 */
async function firstLineAndBoxes(
  locator: Locator,
  others: Array<Locator>,
): Promise<Array<Box>> {
  const [documentRoot, ...drawn] = await wordBoxesInOneFrame([
    locator.page().locator("html"),
    firstLineOf(locator),
    ...others,
  ]);

  return drawn.map((box: FrameBox): Box => {
    return {
      x: box.x - documentRoot!.x,
      y: box.y - documentRoot!.y,
      width: box.width,
      height: box.height,
    };
  });
}

function centreOf(box: Box): number {
  return box.y + box.height / 2;
}

test.describe("the linked infrastructure, and the follow-up check (?linked=)", () => {
  test("a running investigation says what it read about its linked infrastructure, a line that wraps keeping its mark beside its first line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=running&linked=alerts",
    );
    await expect(liveInvestigation(page)).toBeVisible({ timeout: 30000 });

    expect((await stepTexts(page)).slice(0, 2)).toEqual([
      "Starting investigation",
      LINKED_LINE,
    ]);

    const step: Locator = liveInvestigation(page)
      .getByTestId("activity-step-text")
      .filter({ hasText: LINKED_LINE });
    const mark: Locator = step.locator(
      "xpath=preceding-sibling::*[@data-testid='activity-step-mark']",
    );
    const [line, stepBox, markBox] = (await firstLineAndBoxes(step, [
      step,
      mark,
    ])) as [Box, Box, Box];

    // It wraps on a phone, and its mark stays level with its first line.
    expect(stepBox.height, "the line wraps").toBeGreaterThan(
      markBox.height * 2,
    );
    expect(
      Math.abs(centreOf(markBox) - centreOf(line)),
      "the mark beside the first line",
    ).toBeLessThanOrEqual(2);

    // The steps every investigation takes read as words, not tool ids.
    expect(await stepTexts(page)).toContain(
      "Searching past incidents · 3 rows · 0.4s",
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("the steps' detail follows their words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=running&linked=alerts",
    );
    await expect(liveInvestigation(page)).toBeVisible({ timeout: 30000 });

    const step: Locator = liveInvestigation(page)
      .getByTestId("activity-step-text")
      .filter({ hasText: "Aggregating metrics" });
    const detail: Locator = step.getByText("· 80 rows · 1.2s");

    // On the words' own line, right after them.
    const [line, detailBox] = (await firstLineAndBoxes(step, [detail])) as [
      Box,
      Box,
    ];
    expect(Math.abs(centreOf(detailBox) - centreOf(line))).toBeLessThanOrEqual(
      2,
    );
  });

  test("more alerts than it lists: the newest were read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=running&linked=more",
    );
    await expect(liveInvestigation(page)).toContainText(
      "Read the 10 newest open or recent alerts on host checkout-api-7f9c, Docker host checkout-api-7f9c, Kubernetes cluster prod-eks-eu-west-1 and 2 more",
      { timeout: 30000 },
    );
  });

  test("an alert's investigation says when there was nothing on its host", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      ALERT_PATH,
      "telemetry-ai",
      "ai=running&linked=alerts",
    );
    await expect(liveInvestigation(page)).toContainText(
      "No open or recent alerts on host payments-web-2",
      { timeout: 30000 },
    );
    // An alert is never checked again.
    await expect(liveInvestigation(page)).toContainText(
      "OneUptime AI is investigating",
    );
  });

  test("a follow-up check, running, is headed 'checking again', its first line naming the alert that made it check", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=running&linked=followup",
    );
    const live: Locator = liveInvestigation(page);
    await expect(live).toBeVisible({ timeout: 30000 });

    await expect(live.getByRole("heading", { level: 3 })).toHaveText(
      "OneUptime AI is checking again",
    );
    expect((await stepTexts(page)).slice(0, 3)).toEqual([
      "Starting investigation",
      FOLLOW_UP_ACTIVITY_LINE,
      "Read 3 open or recent alerts on host checkout-api-7f9c, Docker host checkout-api-7f9c, Kubernetes cluster prod-eks-eu-west-1 and 2 more",
    ]);
    expect(await stepTexts(page)).toContain(
      "Checking the host's containers · 4 rows · 0.6s",
    );
    expect(await stepTexts(page)).toContain(
      "Reading a resource's telemetry · 4 rows · 0.9s",
    );
    // A first investigation, running, keeps its heading.
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "ai=running&linked=alerts",
    );
    await expect(
      liveInvestigation(page).getByRole("heading", { level: 3 }),
    ).toHaveText("OneUptime AI is investigating", { timeout: 30000 });
  });

  test("a follow-up check's report leads with why it was written, above the Summary, the alert a link", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "linked=followup");
    // Folded to its summary, the report says why it was written once opened.
    await showFullReport(page);
    const lead: Locator = followUpLead(page);
    // The report's markdown is drawn once its renderer has loaded.
    await expect(lead).toContainText(FOLLOW_UP_LEAD_TEXT, { timeout: 30000 });

    expect(await plainText(lead)).toBe(FOLLOW_UP_LEAD_TEXT);
    await expect(lead.locator("strong")).toHaveText("Checked again");
    await expectAbove(lead, summarySection(page), "the lead, then the Summary");
    await expect(summarySection(page)).toContainText(FOLLOW_UP_TLDR_START);
    // Said once, not again inside the report.
    await expect(reportSection(page)).not.toContainText("Checked again");

    // The alert it names opens that alert.
    const alertLink: Locator = referenceLink(lead, "#318");
    await expect(alertLink).toHaveAttribute(
      "href",
      `${DASHBOARD}/alerts/${uuid("30000000", 318)}`,
    );

    // The mark sits level with the line's first words.
    const [line, mark] = (await firstLineAndBoxes(lead, [
      lead.locator("svg"),
    ])) as [Box, Box];
    expect(Math.abs(centreOf(mark) - centreOf(line))).toBeLessThanOrEqual(2);
    expect(await panelsInsideTheCard(page)).toEqual([]);
  });

  test("a first analysis has no lead", async ({ page }: { page: Page }) => {
    await openAiReady(page, INCIDENT_PAGE, "linked=alerts");
    await expect(followUpLead(page)).toHaveCount(0);
  });

  test("the feed says OneUptime AI checked again, and why, apart from the first analysis", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PATH, "linked=followup");
    const feed: Locator = card(page, "Incident Feed");
    const followUp: Locator = feedEntry(feed, FOLLOW_UP_FEED_LEAD);
    await expect(followUp).toHaveCount(1, { timeout: 30000 });

    expect(await plainText(followUp.getByTestId("feed-entry-intro"))).toBe(
      FOLLOW_UP_FEED_LEAD,
    );
    await expect(followUp.getByTestId("feed-entry-body")).toContainText(
      "Alert #318 does not change the earlier analysis",
    );
    await expect(followUp.getByTestId("feed-entry-body")).not.toContainText(
      "Checked again",
    );

    // The first analysis, below it, is posted as it always was.
    const first: Locator = feedEntry(feed, FIRST_ANALYSIS_FEED_LEAD);
    await expect(first).toHaveCount(1);
    await expectAbove(followUp, first, "the newest first");

    // The whole report, its lead included, unfolds under the entry.
    await followUp
      .getByRole("button", { name: "Show the full report" })
      .click();
    await expect(followUp.getByTestId("feed-entry-details")).toContainText(
      "Checked again after alert #318",
    );
  });

  test("the infrastructure tools' evidence reads in words: the containers table and the CPU by state", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "linked=followup");
    await showFullReport(page);
    await expect(followUpLead(page)).toBeVisible({ timeout: 30000 });

    const containers: Locator = await expandEvidence(page, "C2");
    await expect(evidenceToggle(evidenceRow(page, "C2"))).toContainText(
      "Checked a host's containers",
    );
    expect(await definitionPairs(containers)).toEqual(
      expect.arrayContaining([
        { label: "Resource type", value: "Docker Host" },
        { label: "Resource", value: "84000000…" },
        { label: "Ranked by", value: "CPU" },
      ]),
    );
    await expectRowsLoaded(containers);
    await expect(containers.locator("thead th")).toHaveText([
      "Container",
      "Status",
      "CPU avg %",
      "CPU peak %",
      "Memory peak %",
      "Restarts",
      "Last seen",
      "Image",
    ]);
    await expect(containers.locator("tbody tr").first()).toContainText(
      "Stopped reporting",
    );
    // Dated in the reader's time, not by ISO instants.
    await expect(containers).toContainText("Sep 14, 5:49 PM – 6:04 PM");
    await expect(containers).not.toContainText("2026-09-14T17:49");

    const cpu: Locator = await expandEvidence(page, "C3");
    await expect(evidenceToggle(evidenceRow(page, "C3"))).toContainText(
      "Read a resource's telemetry",
    );
    expect(await definitionPairs(cpu)).toEqual(
      expect.arrayContaining([
        { label: "Telemetry", value: "Metrics" },
        { label: "Mode", value: "Trend" },
      ]),
    );
    await expectRowsLoaded(cpu);
    await expect(cpu).toContainText("Avg of system.cpu.utilization by state");
  });

  test("on a phone nothing scrolls sideways, in the light and the dark theme", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });

    for (const query of [
      "linked=followup",
      "linked=followup&theme=dark",
      "ai=running&linked=followup",
    ]) {
      await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
      // A finished check's working is under its folded report.
      if (!query.includes("ai=running")) {
        await showFullReport(page);
      }
      await expect(investigationCard(page)).toContainText("checking again", {
        ignoreCase: true,
        timeout: 30000,
      });
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    }
  });

  test("screenshots", async ({ page }: { page: Page }) => {
    const shots: ReadonlyArray<{ file: string; query: string; width: number }> =
      [
        { file: "ai-card-followup", query: "linked=followup", width: 1440 },
        {
          file: "ai-card-followup-running",
          query: "ai=running&linked=followup",
          width: 1440,
        },
        {
          file: "ai-card-followup-dark",
          query: "linked=followup&theme=dark",
          width: 1440,
        },
        {
          file: "ai-card-followup-mobile",
          query: "linked=followup",
          width: 390,
        },
        {
          file: "ai-card-linked-running-mobile",
          query: "ai=running&linked=alerts",
          width: 390,
        },
      ];

    for (const shot of shots) {
      await page.setViewportSize({ width: shot.width, height: 1000 });
      await openOnTab(page, INCIDENT_PATH, "telemetry-ai", shot.query);
      if (!shot.query.includes("ai=running")) {
        await showFullReport(page);
      }
      await expect(investigationCard(page)).toContainText(
        shot.query.includes("ai=running")
          ? "Starting investigation"
          : REPORT_CAVEAT,
        { timeout: 30000 },
      );
      await page.mouse.move(0, 0);
      await screenshotElement(investigationCard(page), shot.file);
    }

    await page.setViewportSize({ width: 1440, height: 1000 });
    await open(page, INCIDENT_PATH, "linked=followup");
    const feed: Locator = card(page, "Incident Feed");
    await expect(feedEntry(feed, FOLLOW_UP_FEED_LEAD)).toHaveCount(1, {
      timeout: 30000,
    });
    await page.mouse.move(0, 0);
    await screenshotElement(feed, "incident-feed-followup");
  });
});

/*
 * ---------------------------------------------------------------------------
 * A private incident or episode takes no public notes
 * ---------------------------------------------------------------------------
 *
 * ?private=1 makes incident #1042 and incident episode #12 private: on no
 * status page and told to no subscriber, so a public note on them would reach
 * nobody it was written for (Common/Types/StatusPage/PrivateRecordPublicNotes).
 * The incident's state change dialogs fold a private note and ask nothing
 * about subscribers. Their feeds offer no "Add Public Note", and Public is
 * locked in the composer with the reason - the sentence the server refuses
 * one with.
 */
const PRIVATE_INCIDENT_REFUSAL: string =
  "This incident is private, so public notes cannot be added to it. Use a private note.";
const PRIVATE_EPISODE_REFUSAL: string =
  "This episode is private, so public notes cannot be added to it. Use a private note.";

test.describe("a private incident or episode (?private=1)", () => {
  test("Resolve on a private incident folds a private note, asks nothing about subscribers, and sends the note as a private one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=created&private=1");
    await expect(hero(page)).toContainText("Private");

    await heroActions(page).getByRole("button", { name: "Resolve" }).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Resolve Incident",
    });
    await expect(dialog).toBeVisible();
    // A confirm: no subscribers to ask about, and the private note folded.
    await expect(dialog.getByRole("checkbox")).toHaveCount(0);
    await expect(
      dialog.getByRole("button", { name: "Add a public note" }),
    ).toHaveCount(0);
    const noteFold: Locator = dialog.getByRole("button", {
      name: "Add a private note",
    });
    await expect(noteFold).toHaveAttribute("aria-expanded", "false");
    expect((await dialog.boundingBox())!.width).toBeLessThanOrEqual(512);
    await page.mouse.move(0, 0);
    await screenshotElement(dialog, "incident-private-resolve-dialog");

    await noteFold.click();
    await expect(dialog).toContainText(
      "Post a private note about this state change.",
    );
    await dialog.locator('[contenteditable="true"]').first().click();
    await page.keyboard.type("Paged the database team.");
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Resolve", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    const creates: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "IncidentStateTimeline";
      },
    );
    expect(creates).toHaveLength(1);
    // A private note, never a public one, and nobody notified.
    expect(String(creates[0]?.miscDataProps?.["privateNote"])).toContain(
      "Paged the database team.",
    );
    expect(creates[0]?.miscDataProps?.["publicNote"]).toBeUndefined();
    expect(creates[0]?.data?.["shouldStatusPageSubscribersBeNotified"]).toBe(
      false,
    );
    await expectNoErrorStates(page);
  });

  test("Resolve on an incident that is not private still asks about subscribers and folds a public note", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=ongoing");

    await page.locator("#incident-resolve-btn").click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Resolve Incident",
    });
    await expect(
      dialog.getByRole("checkbox", { name: "Notify Status Page Subscribers" }),
    ).toBeChecked();
    await expect(
      dialog.getByRole("button", { name: "Add a public note" }),
    ).toBeVisible();
    await expect(
      dialog.getByRole("button", { name: "Add a private note" }),
    ).toHaveCount(0);
  });

  for (const { eventPage, noteCase, refusal } of [
    {
      eventPage: INCIDENT_PAGE,
      noteCase: INCIDENT_PRIVATE_NOTE,
      refusal: PRIVATE_INCIDENT_REFUSAL,
    },
    {
      eventPage: INCIDENT_EPISODE_PAGE,
      noteCase: {
        ...FEED_NOTES[4]!,
        visibility: "private" as const,
        audienceHint: "Only people who can see this episode can read this",
      },
      refusal: PRIVATE_EPISODE_REFUSAL,
    },
  ]) {
    test(`the private ${eventPage.name}'s feed takes a private note, and locks Public with why`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage, "private=1");
      await expect(
        card(page, eventPage.feed).getByTestId("feed-add-public-note"),
      ).toHaveCount(0);

      // The header's button opens the note it takes.
      await hero(page).getByRole("button", { name: "Post Update" }).click();
      const composer: Locator = noteComposer(page, eventPage.feed);
      await expect(composer.getByTestId("note-audience-hint")).toHaveText(
        noteCase.audienceHint,
      );
      await page.keyboard.type("Nobody outside may read this.");

      const publicOption: Locator = composer.getByTestId(
        "note-audience-public",
      );
      await expect(publicOption).toHaveAttribute("aria-disabled", "true");
      await expect(publicOption).toHaveAccessibleDescription(refusal);

      // Hovered, it says why; pressed, it changes nothing.
      await publicOption.hover();
      await expect(
        page.getByRole("tooltip").filter({ hasText: refusal }),
      ).toBeVisible();
      await publicOption.click({ force: true });
      await expect(
        composer.getByTestId("note-audience-private"),
      ).toHaveAttribute("aria-pressed", "true");
      await expect(noteEditor(composer)).toContainText(
        "Nobody outside may read this.",
      );
      expect(await notesPosted(page, "IncidentPublicNote")).toEqual([]);
      expect(await notesPosted(page, "IncidentEpisodePublicNote")).toEqual([]);
    });
  }

  test("an incident that is not private offers Add Public Note as always", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const composer: Locator = await openFeedNote(page, INCIDENT_PUBLIC_NOTE);
    await expect(
      composer.getByTestId("note-audience-private"),
    ).not.toHaveAttribute("aria-disabled", "true");
  });

  test("screenshots of the private incident's locked Public", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "private=1");

    const composer: Locator = await openFeedNote(page, INCIDENT_PRIVATE_NOTE);
    await page.keyboard.type("Paged the database team.");
    await composer.getByTestId("note-audience-public").hover();
    const tooltip: Locator = page
      .getByRole("tooltip")
      .filter({ hasText: PRIVATE_INCIDENT_REFUSAL });
    await expect(tooltip).toBeVisible();

    // The composer and the tooltip over it, in one shot.
    const boxes: Array<Box> = await documentBoxes(page, [composer, tooltip]);
    const left: number = Math.min(
      ...boxes.map((box: Box): number => {
        return box.x;
      }),
    );
    const top: number = Math.min(
      ...boxes.map((box: Box): number => {
        return box.y;
      }),
    );
    const right: number = Math.max(
      ...boxes.map((box: Box): number => {
        return box.x + box.width;
      }),
    );
    const bottom: number = Math.max(
      ...boxes.map((box: Box): number => {
        return box.y + box.height;
      }),
    );
    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: path.join(
        SCREENSHOTS,
        "incident-private-feed-public-note-locked-synthetic.png",
      ),
      fullPage: true,
      clip: {
        x: Math.max(0, left - 16),
        y: Math.max(0, top - 16),
        width: right - left + 32,
        height: bottom - top + 32,
      },
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * An incident call's transcript (?calls=, ?transcriptFetch=) - issue #4875
 * ---------------------------------------------------------------------------
 *
 * Incident #1042's Zoom meeting keeps its transcript: read from Zoom, or
 * added by a person (a Microsoft Teams meeting's, which Microsoft lets no
 * app read). OneUptime AI reads it and suggests the root cause on the AI
 * card - marked as a suggestion, resting on quoted lines - and nothing
 * reaches the incident until a person uses it.
 */
test.describe("an incident call's transcript (?calls=)", () => {
  const ZOOM_CALL_ID: string = uuid("88000000", 1);

  function callsCard(page: Page): Locator {
    return page.getByTestId("event-video-calls-card");
  }

  function callSummary(page: Page): Locator {
    return page.getByTestId("call-summary");
  }

  /*
   * The AI card's call summaries, read where the card is drawn: since
   * #12512 it is mounted when Telemetry & AI is first opened, and kept
   * mounted after, so on Overview & Timeline there is never one to count.
   * Counted once the card's region has settled. The calls are the page's
   * own read, which the Video Call card shows, so a test reads that card
   * first: then the AI card shows what they hold as soon as it is drawn.
   */
  async function settledCallSummaries(page: Page): Promise<Locator> {
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(page.locator("#ai-investigation")).toHaveAttribute(
      "aria-busy",
      "false",
    );
    return page.getByTestId("call-summaries");
  }

  // The Incident Feed card (the tests below name the Video Call card "card").
  function incidentFeed(page: Page): Locator {
    return page.getByTestId("card").filter({
      has: page.getByRole("heading", {
        level: 2,
        name: "Incident Feed",
        exact: true,
      }),
    });
  }

  async function transcriptRequests(
    page: Page,
    method: string,
    route: string,
  ): Promise<Array<RecordedApiRequest>> {
    return (
      await apiRequestsTo(page, `/incident-video-call/${ZOOM_CALL_ID}/${route}`)
    ).filter((request: RecordedApiRequest): boolean => {
      return request.method === method;
    });
  }

  test("Get from Zoom reads the transcript, and what OneUptime AI suggests appears on the AI card without a reload", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=zoom");

    const card: Locator = callsCard(page);
    await expect(
      card.getByText(
        "Add it after the call: OneUptime AI reads it and suggests the root cause, for you to review.",
      ),
    ).toBeVisible();
    /*
     * Nothing read yet: the AI card says nothing about the call. It stays
     * mounted from here on, so what it suggests must reach it without a
     * reload.
     */
    await expect(await settledCallSummaries(page)).toHaveCount(0);
    await selectOverviewTab(page, "Overview & Timeline");

    await card.getByRole("button", { name: "Get from Zoom" }).click();

    await expect(card.getByTestId("call-transcript-reading")).toHaveText(
      "OneUptime AI is reading it…",
    );
    await expect(card.getByTestId("call-transcript-facts")).toContainText(
      "11 minutes · 3 speakers · Read from Zoom",
    );

    // The page looks again while it reads.
    await expect(card.getByTestId("call-transcript-read")).toContainText(
      "OneUptime AI suggested a root cause. Review it",
      { timeout: 30000 },
    );
    expect(
      await transcriptRequests(page, "POST", "transcript/from-provider"),
    ).toHaveLength(1);

    // The feed says who added it, as it says who did anything else.
    const added: Locator = feedEntry(incidentFeed(page), "transcript");
    await expect(added).toHaveAttribute(
      "data-event-type",
      "VideoCallTranscriptAdded",
    );
    expect(await plainText(added.getByTestId("feed-entry-lead"))).toBe(
      "Maya Chen added the call's transcript from Zoom: 11 minutes, 3 speakers, 12 remarks.",
    );

    await card.getByTestId("call-transcript-review").click();

    await expect(callSummary(page)).toBeFocused();
    await expect(callSummary(page)).toBeInViewport();
    await expect(
      callSummary(page).getByTestId("call-summary-status"),
    ).toHaveText("Not confirmed");
    await expectNoErrorStates(page);
  });

  test("when Zoom has no transcript to give, the card says why and what to do", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * One short sentence of the card's own for each answer, in the reader's
     * language; what Zoom said - scope names and all - behind Show details.
     */
    const answers: Array<{
      mode: string;
      text: string;
      zoomSaid: string;
      docs: boolean;
    }> = [
      {
        mode: "not-ready",
        text: "Zoom is still preparing this meeting's transcript. Try again in a few minutes.",
        zoomSaid: "It is usually ready within twice the length of the call.",
        docs: false,
      },
      {
        mode: "permission",
        text: "The Zoom connection is not allowed to read transcripts yet.",
        zoomSaid: "cloud_recording:read:list_recording_files:admin",
        docs: true,
      },
      {
        mode: "not-transcribed",
        text: "Zoom kept no transcript of this meeting. Add it yourself, or turn transcripts on for the next call.",
        zoomSaid: "Audio transcript on",
        docs: true,
      },
    ];

    for (const answer of answers) {
      await openReady(
        page,
        INCIDENT_PAGE,
        `calls=zoom&transcriptFetch=${answer.mode}`,
      );

      const card: Locator = callsCard(page);
      await card.getByRole("button", { name: "Get from Zoom" }).click();

      const outcome: Locator = card.getByTestId("call-transcript-outcome");
      await expect(
        outcome.getByTestId("call-transcript-outcome-headline"),
      ).toHaveText(answer.text);
      await expect(outcome).not.toContainText(answer.zoomSaid);

      const toggle: Locator = outcome.getByRole("button", {
        name: "Show details",
      });
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
      await toggle.click();
      await expect(
        outcome.getByTestId("call-transcript-outcome-details"),
      ).toContainText(answer.zoomSaid);
      await expect(
        outcome.getByRole("button", { name: "Hide details" }),
      ).toHaveAttribute("aria-expanded", "true");

      const docs: Locator = outcome.getByRole("link", {
        name: "How to set it up",
      });

      if (answer.docs) {
        await expect(docs).toHaveAttribute(
          "href",
          /\/docs\/workspace-connections\/video-calls#call-transcripts$/,
        );
        await expect(docs).toHaveAttribute("target", "_blank");
        await expect(docs).toHaveAttribute("rel", "noopener noreferrer");
      } else {
        await expect(docs).toHaveCount(0);
      }

      // Nothing was added: the transcript is still to get.
      await expect(card.getByTestId("call-transcript-facts")).toHaveCount(0);

      await outcome.getByRole("button", { name: "Dismiss" }).click();
      await expect(outcome).toHaveCount(0);
    }

    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(
      page,
      INCIDENT_PAGE,
      "calls=zoom&transcriptFetch=permission",
    );
    await callsCard(page)
      .getByRole("button", { name: "Get from Zoom" })
      .click();
    await expect(
      callsCard(page).getByTestId("call-transcript-outcome"),
    ).toBeVisible();
    await callsCard(page).getByRole("button", { name: "Show details" }).click();
    await expect(
      callsCard(page).getByTestId("call-transcript-outcome-details"),
    ).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("a Microsoft Teams meeting's transcript is added by hand, and read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=teams");

    const card: Locator = callsCard(page);
    await expect(card.getByTestId("call-transcript-get")).toHaveCount(0);

    await card.getByRole("button", { name: "Add transcript" }).click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Add the call's transcript",
    });
    await expect(dialog).toContainText(
      "In Microsoft Teams, open the meeting's Recap, then Transcript, and download it as a .vtt file.",
    );
    await expect(
      dialog.getByRole("button", { name: "Add transcript" }),
    ).toBeDisabled();

    const text: string =
      "[00:00:05] Priya Shah: Checkout is timing out.\n[00:12:03] Sam Lee: The pool maxes at 50.";
    await dialog.getByTestId("add-call-transcript-text").fill(text);
    await dialog.getByRole("button", { name: "Add transcript" }).click();
    await expect(dialog).toHaveCount(0);

    const [added] = await transcriptRequests(page, "POST", "transcript");
    expect(added?.body).toEqual({ text });

    await expect(card.getByTestId("call-transcript-facts")).toContainText(
      "12 minutes · 2 speakers · Added by Maya Chen 1 minute ago",
    );
    expect(
      await plainText(
        feedEntry(incidentFeed(page), "transcript").getByTestId(
          "feed-entry-lead",
        ),
      ),
    ).toBe(
      "Maya Chen added a transcript of the Microsoft Teams meeting: 12 minutes, 2 speakers, 2 remarks.",
    );
    await expect(card.getByTestId("call-transcript-read")).toBeVisible({
      timeout: 30000,
    });
  });

  /*
   * A file extension in a Persian or Arabic sentence of the Add transcript
   * dialog keeps its dot before its letters (issue #7419): ".vtt", never
   * "vtt.". Laid out as the locale file holds the sentence, the dot - a
   * sign with no direction of its own - is drawn after the letters on a
   * page read from the right; the Dashboard's i18next sets each extension
   * apart as code (Common/UI/Utils/CodeReadsAsWritten). Measured on the
   * drawn text itself: the dot's box is left of its letters' box.
   */
  interface DrawnExtension {
    extension: string;
    dotRight: number;
    lettersLeft: number;
  }

  async function drawnExtensions(
    line: Locator,
    extensions: ReadonlyArray<string>,
  ): Promise<Array<DrawnExtension>> {
    return line.evaluate((element: Element, written: ReadonlyArray<string>) => {
      const found: Array<DrawnExtension> = [];
      const walker: TreeWalker = document.createTreeWalker(
        element,
        NodeFilter.SHOW_TEXT,
      );

      for (
        let node: Node | null = walker.nextNode();
        node;
        node = walker.nextNode()
      ) {
        const text: string = node.textContent || "";

        for (const extension of written) {
          const at: number = text.indexOf(extension);

          if (at < 0) {
            continue;
          }

          const dot: Range = document.createRange();
          dot.setStart(node, at);
          dot.setEnd(node, at + 1);
          const letters: Range = document.createRange();
          letters.setStart(node, at + 1);
          letters.setEnd(node, at + extension.length);

          found.push({
            extension,
            dotRight: dot.getBoundingClientRect().right,
            lettersLeft: letters.getBoundingClientRect().left,
          });
        }
      }

      return found;
    }, extensions);
  }

  function expectDotsFirst(drawn: Array<DrawnExtension>): void {
    for (const extension of drawn) {
      expect([
        extension.extension,
        extension.dotRight <= extension.lettersLeft + 0.5,
      ]).toEqual([extension.extension, true]);
    }
  }

  async function openAddTranscript(
    page: Page,
    query: string,
  ): Promise<Locator> {
    await open(page, INCIDENT_PATH, query);
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    const add: Locator = callsCard(page).getByTestId("call-transcript-add");
    await expect(add).toBeVisible({ timeout: 30000 });
    await add.click();
    const dialog: Locator = page.getByTestId("add-call-transcript");
    await expect(dialog).toBeVisible();
    return dialog;
  }

  test("on a Persian page, the Add transcript dialog draws .vtt, .srt and .txt with their dots first (?calls=teams&lang=fa&dir=auto)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openAddTranscript(
      page,
      "calls=teams&lang=fa&dir=auto",
    );

    const dropZone: Locator = dialog
      .getByTestId("add-call-transcript-choose-file")
      .locator("span")
      .last();
    const hint: Locator = dialog.getByTestId("add-call-transcript-hint");

    const inDropZone: Array<DrawnExtension> = await drawnExtensions(dropZone, [
      ".vtt",
      ".srt",
      ".txt",
    ]);
    const inHint: Array<DrawnExtension> = await drawnExtensions(hint, [".vtt"]);

    expect(
      inDropZone.map((drawn: DrawnExtension): string => {
        return drawn.extension;
      }),
    ).toEqual([".vtt", ".srt", ".txt"]);
    expect(inHint).toHaveLength(1);
    expectDotsFirst(inDropZone);
    expectDotsFirst(inHint);
    // The limit, a value of the sentence, in Persian digits.
    await expect(dropZone).toContainText("۵ MB");

    await screenshotElement(dialog, "add-call-transcript-fa");
  });

  test("on an Arabic page, Zoom's line draws (.vtt) with its dot first, at 390px (?calls=zoom&lang=ar&dir=auto)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const dialog: Locator = await openAddTranscript(
      page,
      "calls=zoom&lang=ar&dir=auto",
    );

    const inHint: Array<DrawnExtension> = await drawnExtensions(
      dialog.getByTestId("add-call-transcript-hint"),
      [".vtt"],
    );

    expect(inHint).toHaveLength(1);
    expectDotsFirst(inHint);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(dialog, "add-call-transcript-ar-390");
  });

  test("the suggested root cause: marked Not confirmed, resting on the call's lines in the order they were said", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=transcript");
    await selectOverviewTab(page, "Telemetry & AI");

    const section: Locator = callSummary(page);
    await expect(section).toContainText("From the incident's call");
    await expect(section.getByTestId("call-summary-status")).toHaveText(
      "Not confirmed",
    );
    await expect(section).toContainText(
      "Said on the call: someone found or confirmed it.",
    );

    const quotes: Locator = section.getByTestId("call-summary-quote");
    await expect(quotes).toHaveCount(3);
    expect(
      await quotes.evaluateAll(
        (items: Array<Element>): Array<string | null> => {
          return items.map((item: Element): string | null => {
            return item.getAttribute("data-line");
          });
        },
      ),
    ).toEqual(["6", "10", "11"]);
    await expect(quotes.first()).toContainText("00:04:03 · Sam Rivera");

    // Nothing reached the incident by being suggested.
    expect(
      (await fixture(page)).updates.filter((write: RecordedWrite): boolean => {
        return write.modelName === "Incident";
      }),
    ).toEqual([]);

    // The rest of what the call said is folded under it.
    const details: Locator = section.getByTestId("call-summary-details");
    await expect(details).not.toHaveAttribute("open", "");
    await details.locator("summary").click();

    // What the call confirmed, then the hypotheses: two lists, no tags.
    const confirmed: Locator = details.getByTestId("call-summary-confirmed");
    const hypotheses: Locator = details.getByTestId("call-summary-hypotheses");
    await expect(confirmed.getByRole("heading", { level: 5 })).toHaveText(
      "Confirmed on the call",
    );
    await expect(confirmed.getByTestId("call-summary-point")).toHaveText([
      "The orders database itself was healthy. 00:00:31",
      "Requests waited about two seconds in pg.pool.connect. 00:01:12",
    ]);
    await expect(hypotheses.getByRole("heading", { level: 5 })).toHaveText(
      "Hypotheses",
    );
    await expect(hypotheses.getByTestId("call-summary-point")).toHaveText([
      "A cold cache may have added to it. 00:05:02",
    ]);
    const [confirmedBox, hypothesesBox] = (await boxesInOneFrame([
      confirmed,
      hypotheses,
    ])) as [FrameBox, FrameBox];

    expect(confirmedBox.y < hypothesesBox.y).toBe(true);
    await expect(details.getByTestId("call-summary-actions")).toContainText(
      "Add an alert on database pool usage. (Jordan Patel)",
    );
  });

  test("View transcript starts on the quoted lines, highlighted", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=transcript");
    await selectOverviewTab(page, "Telemetry & AI");

    await callSummary(page)
      .getByRole("button", { name: "View transcript" })
      .click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Transcript of the Zoom meeting",
    });
    const lines: Locator = dialog.getByTestId("call-transcript-line");
    await expect(lines).toHaveCount(12);
    await expect(
      dialog.getByTestId("call-transcript-highlight-legend"),
    ).toBeVisible();
    await expect(dialog.locator("[data-highlighted='true']")).toHaveCount(3);
    await expect(lines.nth(5)).toHaveAttribute("data-highlighted", "true");

    await dialog.getByTestId("call-transcript-search").fill("rollback");
    await expect(lines).toHaveCount(1);
    await expect(lines.first()).toContainText(
      "Rollback done, p95 is back under 300 milliseconds.",
    );
  });

  test("Use as root cause: the editor shows the suggestion as written, nothing is saved until the person saves it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=transcript");
    await selectOverviewTab(page, "Telemetry & AI");

    const section: Locator = callSummary(page);
    await section.getByRole("button", { name: "Use as root cause" }).click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Use as root cause",
    });
    const editor: Locator = dialog.locator('[contenteditable="true"]').first();

    // It opens in the editor, named for what it holds - not on its Bold button.
    await expect(editor).toBeFocused();
    await expect(
      dialog.getByRole("textbox", { name: "Root Cause" }),
    ).toBeVisible();

    // An identifier stays as written: code, never italic.
    await expect(editor.locator("code").first()).toHaveText("DB_POOL_MAX=10");
    await expect(editor.locator("em")).toHaveCount(0);
    await expect(editor.locator("blockquote")).toHaveCount(3);
    await expect(editor.locator("blockquote").first()).toContainText(
      "00:04:03 · Sam Rivera: The new release has DB_POOL_MAX=10, it was 40 before.",
    );

    // It replaces the incident's root cause, which it shows.
    await expect(dialog).toContainText(
      "It replaces the incident's current root cause. Show it",
    );

    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    expect(
      await transcriptRequests(page, "POST", "root-cause-suggestion"),
    ).toEqual([]);

    await section.getByRole("button", { name: "Use as root cause" }).click();
    await page
      .getByRole("dialog", { name: "Use as root cause" })
      .getByRole("button", { name: "Save as root cause" })
      .click();
    await expect(
      page.getByRole("dialog", { name: "Use as root cause" }),
    ).toHaveCount(0);

    const [decision] = await transcriptRequests(
      page,
      "POST",
      "root-cause-suggestion",
    );
    expect(decision?.body["decision"]).toBe("Accepted");
    expect(String(decision?.body["rootCause"])).toContain(
      "shipped with `DB_POOL_MAX=10` instead of 40",
    );
    expect(String(decision?.body["rootCause"])).toContain(
      "> 00:04:03 · Sam Rivera: The new release has `DB_POOL_MAX=10`, it was 40 before.",
    );

    await expect(section.getByTestId("call-summary-status")).toHaveText(
      "Used as root cause",
    );
    await expect(
      section.getByRole("link", { name: "View root cause" }),
    ).toBeVisible();
    await selectOverviewTab(page, "Overview & Timeline");
    await expect(
      callsCard(page).getByTestId("call-transcript-read"),
    ).toContainText("Used as the incident's root cause.");
  });

  test("a save the server refuses keeps the dialog open and says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=transcript&fail=suggestion");
    await selectOverviewTab(page, "Telemetry & AI");

    await callSummary(page)
      .getByRole("button", { name: "Use as root cause" })
      .click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Use as root cause",
    });
    await dialog.getByRole("button", { name: "Save as root cause" }).click();

    await expect(dialog).toContainText(
      "You do not have permission to edit this incident's root cause.",
    );
    await expect(
      callSummary(page).getByTestId("call-summary-status"),
    ).toHaveText("Not confirmed");
  });

  test("Dismiss sets the suggestion aside, and Undo brings it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=transcript");
    await selectOverviewTab(page, "Telemetry & AI");

    const section: Locator = callSummary(page);
    await section.getByRole("button", { name: "Dismiss" }).click();

    await expect(section.getByTestId("call-summary-status")).toHaveText(
      "Dismissed",
    );
    await expect(section).toContainText("Maya Chen dismissed it 1 minute ago");
    // Set aside: its one sentence stays, its quotes and its basis go.
    await expect(section.getByTestId("call-summary-quote")).toHaveCount(0);
    await expect(section.getByTestId("call-summary-basis")).toHaveCount(0);
    await expect(
      section.getByTestId("call-summary-root-cause-text"),
    ).toBeVisible();

    await section.getByRole("button", { name: "Undo" }).click();
    await expect(section.getByTestId("call-summary-status")).toHaveText(
      "Not confirmed",
    );
    await expect(section.getByTestId("call-summary-quote")).toHaveCount(3);

    expect(
      (await transcriptRequests(page, "POST", "root-cause-suggestion")).map(
        (request: RecordedApiRequest): unknown => {
          return request.body["decision"];
        },
      ),
    ).toEqual(["Dismissed", "Suggested"]);
  });

  test("a decision already made: who used it, or dismissed it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=accepted");
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(callSummary(page)).toContainText(
      "Jordan Patel used it as the incident's root cause",
    );
    await expect(
      callSummary(page).getByRole("button", { name: "Use as root cause" }),
    ).toHaveCount(0);

    await openReady(page, INCIDENT_PAGE, "calls=dismissed");
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(callSummary(page)).toContainText("Jordan Patel dismissed it");
    await expect(
      callSummary(page).getByRole("button", { name: "Undo" }),
    ).toBeVisible();
  });

  test("a call that did not settle the cause suggests none, and says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=not-enough");
    await expect(
      callsCard(page).getByTestId("call-transcript-read"),
    ).toContainText("not enough was said to suggest a root cause");

    await selectOverviewTab(page, "Telemetry & AI");
    const section: Locator = callSummary(page);
    await expect(section.getByTestId("call-summary-not-enough")).toContainText(
      "Not enough was said on the call to suggest a root cause",
    );
    await expect(section.getByTestId("call-summary-root-cause")).toHaveCount(0);
    await expect(section.getByTestId("call-summary-details")).toHaveAttribute(
      "open",
      "",
    );
  });

  test("a reading that failed, or stopped part-way, is offered again from either card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=failed");
    await expect(
      callsCard(page).getByTestId("call-transcript-read-failed"),
    ).toContainText("OneUptime AI could not read it.");

    await selectOverviewTab(page, "Telemetry & AI");
    await expect(page.getByTestId("call-summary-failed")).toContainText(
      "This project reached its daily AI token limit.",
    );

    await page.getByTestId("call-summary-read-again").click();
    await expect(page.getByTestId("call-summary-reading")).toBeVisible();
    await expect(
      callSummary(page).getByTestId("call-summary-status"),
    ).toHaveText("Not confirmed", { timeout: 30000 });
    expect(await transcriptRequests(page, "POST", "call-summary")).toHaveLength(
      1,
    );

    await openReady(page, INCIDENT_PAGE, "calls=stuck");
    await expect(
      callsCard(page).getByTestId("call-transcript-read-failed"),
    ).toContainText("OneUptime AI took too long to read it.");
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(page.getByTestId("call-summary-failed")).toContainText(
      "Reading the transcript took too long",
    );
  });

  test("AI off for the project: the card says so, and the AI card says nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=skipped");

    const skipped: Locator = callsCard(page).getByTestId(
      "call-transcript-read-skipped",
    );
    await expect(skipped).toHaveText(
      "AI is off for this project, so OneUptime AI did not read it. Open AI Features",
    );
    await expect(
      skipped.getByRole("link", { name: "Open AI Features" }),
    ).toHaveAttribute(
      "href",
      "/dashboard/10000000-0000-4000-8000-000000000001/settings/ai-features",
    );
    await expect(await settledCallSummaries(page)).toHaveCount(0);
  });

  /*
   * Record and transcribe incident calls (Project Settings > Workspace >
   * Video Calls): OneUptime gets the call's transcript by itself once the
   * call is over, and what OneUptime AI read in it is the incident's next
   * feed item.
   */
  test("while OneUptime waits to get Zoom's transcript by itself, the card says so, and Get and Add stay", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=waiting");

    const card: Locator = callsCard(page);

    await expect(card.getByTestId("call-transcript-waiting")).toHaveText(
      "OneUptime gets it from Zoom once the call is over, and OneUptime AI reads it.",
    );
    // Not the line for a call nobody waits on.
    await expect(
      card.getByText(
        "Add it after the call: OneUptime AI reads it and suggests the root cause, for you to review.",
      ),
    ).toHaveCount(0);
    await expect(
      card.getByRole("button", { name: "Get from Zoom" }),
    ).toBeVisible();
    await expect(
      card.getByRole("button", { name: "Add transcript" }),
    ).toBeVisible();
    await expect(await settledCallSummaries(page)).toHaveCount(0);
    await expectNoErrorStates(page);
  });

  test("once OneUptime stopped waiting, the card says what Zoom answered, with how to set it up", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=fetch-stopped");

    const card: Locator = callsCard(page);
    const stopped: Locator = card.getByTestId("call-transcript-fetch-stopped");

    await expect(stopped).toHaveAttribute("data-reason", "NotTranscribed");
    await expect(stopped).toContainText(
      "Zoom kept no transcript of this meeting. Add it yourself, or turn transcripts on for the next call.",
    );
    await expect(
      stopped.getByRole("link", { name: "How to set it up" }),
    ).toHaveAttribute("target", "_blank");
    await expect(card.getByTestId("call-transcript-waiting")).toHaveCount(0);
    // Get and Add are still there, to try again or add it by hand.
    await expect(
      card.getByRole("button", { name: "Get from Zoom" }),
    ).toBeVisible();
    await expectNoErrorStates(page);
  });

  /*
   * Microsoft Teams: a meeting OneUptime put on its organizer's calendar is
   * waited on and read like a Zoom one; one it could not put there started
   * unrecorded, and its card says why from the start.
   */
  test("a Microsoft Teams call on its organizer's calendar is waited on, and Get from Microsoft Teams reads it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=teams-recorded");

    const card: Locator = callsCard(page);

    await expect(card.getByTestId("call-transcript-waiting")).toHaveText(
      "OneUptime gets it from Microsoft Teams once the call is over, and OneUptime AI reads it.",
    );

    await card
      .getByRole("button", { name: "Get from Microsoft Teams" })
      .click();

    await expect(card.getByTestId("call-transcript-facts")).toContainText(
      "11 minutes · 3 speakers · Read from Microsoft Teams",
    );
    await expect(card.getByTestId("call-transcript-waiting")).toHaveCount(0);
    expect(
      await transcriptRequests(page, "POST", "transcript/from-provider"),
    ).toHaveLength(1);
    expect(
      await plainText(
        feedEntry(incidentFeed(page), "transcript").getByTestId(
          "feed-entry-lead",
        ),
      ),
    ).toBe(
      "Maya Chen added the call's transcript from Microsoft Teams: 11 minutes, 3 speakers, 12 remarks.",
    );
    await expectNoErrorStates(page);
  });

  test("a Microsoft Teams call OneUptime could not put on a calendar says so from the start, with how to set it up, and Add transcript", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=teams-not-recorded");

    const card: Locator = callsCard(page);
    const stopped: Locator = card.getByTestId("call-transcript-fetch-stopped");

    await expect(stopped).toHaveAttribute("data-reason", "PermissionMissing");
    await expect(stopped).toContainText(
      "The Microsoft Teams connection is not allowed to read transcripts yet.",
    );
    await expect(
      stopped.getByRole("link", { name: "How to set it up" }),
    ).toHaveAttribute(
      "href",
      /\/docs\/workspace-connections\/video-calls#call-transcripts$/,
    );
    await expect(card.getByTestId("call-transcript-waiting")).toHaveCount(0);
    // Never on a calendar: there is nothing to get, so it is added by hand.
    await expect(card.getByTestId("call-transcript-get")).toHaveCount(0);
    await expect(
      card.getByRole("button", { name: "Add transcript" }),
    ).toBeVisible();
    await screenshotElement(card, "teams-call-not-recorded");
    await expectNoErrorStates(page);
  });

  test("what OneUptime AI read in the call is OneUptime AI's note in the incident's feed, the cause marked as a suggestion", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=summary");

    const entry: Locator = feedEntry(
      incidentFeed(page),
      "OneUptime AI read the transcript of the Zoom meeting",
    );

    await expect(entry).toHaveCount(1);
    await expect(entry).toHaveAttribute("data-event-type", "VideoCallSummary");
    // Nobody's name on it: it is OneUptime AI's.
    await expect(entry.getByTestId("feed-entry-author")).toHaveCount(0);

    const body: Locator = entry.getByTestId("feed-entry-body");

    await expect(body).toHaveAttribute("data-note", "true");
    await expect(body).toContainText("Suggested root cause (not confirmed):");
    await expect(body).toContainText(
      "Stated on the call. Use it as the incident's root cause, or dismiss it, on the incident's page.",
    );

    for (const part of [
      "Confirmed on the call",
      "Hypotheses",
      "What was tried",
      "Decisions",
      "Follow-ups",
      "Open questions",
    ]) {
      await expect(body.getByText(part, { exact: true })).toBeVisible();
    }

    await expect(body).toContainText(
      "Add an alert on database pool usage. (Jordan Patel)",
    );
    // A name with underscores reads as written, never as emphasis.
    await expect(body).toContainText("Why the release changed DB_POOL_MAX.");
    await expect(
      body.locator("em, strong").filter({ hasText: "POOL" }),
    ).toHaveCount(0);
    await screenshotElement(entry, "feed-call-summary");
    /*
     * And the AI card shows the same reading, for Use as root cause, on
     * Telemetry & AI: the card is drawn once its tab is opened (#12512).
     */
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(
      callSummary(page).getByTestId("call-summary-status"),
    ).toHaveText("Not confirmed");
    await expectNoErrorStates(page);
  });

  test("removing the transcript asks first and keeps the incident's root cause", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=transcript");

    // The AI card has what OneUptime AI read in the call...
    await expect(await settledCallSummaries(page)).toHaveCount(1);
    await selectOverviewTab(page, "Overview & Timeline");

    const card: Locator = callsCard(page);
    await card.getByTestId("call-transcript-menu-button").click();
    await page.getByRole("menuitem", { name: "Remove transcript" }).click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Remove the transcript?",
    });
    await expect(dialog).toContainText("The incident's root cause is kept.");
    await dialog.getByRole("button", { name: "Remove" }).click();
    await expect(dialog).toHaveCount(0);

    expect(await transcriptRequests(page, "DELETE", "transcript")).toHaveLength(
      1,
    );
    await expect(
      card.getByRole("button", { name: "Get from Zoom" }),
    ).toBeVisible();
    // ...and nothing of it once the transcript is gone.
    await expect(await settledCallSummaries(page)).toHaveCount(0);
  });

  test("two calls: each named for its own, the earlier one's transcript on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "calls=two");

    // The AI card is drawn once Telemetry & AI is opened (#12512).
    await selectOverviewTab(page, "Telemetry & AI");
    await expect(callSummary(page)).toContainText("From the Zoom meeting");

    await selectOverviewTab(page, "Overview & Timeline");
    const rows: Locator = callsCard(page).getByTestId("event-video-call");
    await expect(rows).toHaveCount(2);
    await expect(
      rows.nth(1).getByRole("button", { name: "Add transcript" }),
    ).toBeVisible();
  });

  test("on a phone and in the dark theme, both cards fit and read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openReady(page, INCIDENT_PAGE, "calls=transcript");
    await page.mouse.move(0, 0);
    await screenshotElement(callsCard(page), "incident-call-transcript-card");
    await selectOverviewTab(page, "Telemetry & AI");
    await screenshotElement(
      page.getByTestId("call-summaries"),
      "incident-call-summary",
    );

    await openReady(page, INCIDENT_PAGE, "calls=transcript&theme=dark");
    await page.mouse.move(0, 0);
    await screenshotElement(
      callsCard(page),
      "incident-call-transcript-card-dark",
    );
    await selectOverviewTab(page, "Telemetry & AI");
    await screenshotElement(
      page.getByTestId("call-summaries"),
      "incident-call-summary-dark",
    );

    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, INCIDENT_PAGE, "calls=transcript");
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    /*
     * The heading shares its line with the menu's mark alone, and View
     * transcript has a row of its own under the reading, as wide as the
     * card on a phone; Copy link and Remove go under Join call together.
     */
    const [heading, menu, read, view] = (await documentBoxes(page, [
      callsCard(page).getByTestId("call-transcript-heading"),
      callsCard(page).getByTestId("call-transcript-menu-button"),
      callsCard(page).getByTestId("call-transcript-read"),
      callsCard(page).getByTestId("call-transcript-view"),
    ])) as [Box, Box, Box, Box];
    expect(
      Math.abs(menu.y + menu.height / 2 - (heading.y + heading.height / 2)),
    ).toBeLessThanOrEqual(2);
    expect(view.y).toBeGreaterThanOrEqual(read.y + read.height);
    expect(view.width).toBeGreaterThan(menu.x - heading.x);

    const [join, secondary] = (await documentBoxes(page, [
      callsCard(page).getByTestId("event-video-call-join"),
      callsCard(page).getByTestId("event-video-call-secondary-actions"),
    ])) as [Box, Box];
    expect(secondary.y).toBeGreaterThanOrEqual(join.y + join.height);

    await selectOverviewTab(page, "Telemetry & AI");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(
      page.getByTestId("call-summaries"),
      "incident-call-summary-mobile",
    );
  });
});

/*
 * ---------------------------------------------------------------------------
 * Time to acknowledge after paging
 * ---------------------------------------------------------------------------
 * How long an answer took counts from when the record began. For a record
 * somebody was paged about (First Paged At), the strip says it once more
 * under the state, counted from the first page. Nothing changes for a record
 * nobody was paged about. ?paged=paged pages incident #1042 at 18:02 and
 * alert #311 at 18:07, a minute after each began; ?paged=never adds the
 * measurement and pages nobody (Fixture.js).
 */

const AFTER_PAGING_INCIDENT_MEASUREMENTS: Array<MeasurementRow> = [
  INCIDENT_MEASUREMENTS[0]!,
  {
    name: "Time to acknowledge after paging",
    summary: "First paged → Acknowledged",
    value: withUnit(2, "minutes"),
    reason: null,
  },
  ...INCIDENT_MEASUREMENTS.slice(1),
];

test.describe("time to acknowledge after paging", () => {
  test("incident-overview: under Acknowledged, the time after paging follows the time since it was declared", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "paged=paged");

    // Read as written: each number held to its unit (#8669).
    expect(await stripStates(page)).toEqual([
      INCIDENT_PAGE.states[0],
      {
        ...INCIDENT_PAGE.states[1],
        notes: [
          `${withUnit(3, "minutes")} after it was declared`,
          `${withUnit(2, "minutes")} after paging`,
        ],
      },
      // Nobody is paged to resolve: that stays counted from the start.
      INCIDENT_PAGE.states[2],
    ]);

    // The measurement sits next to Time to acknowledge.
    await expect(measurementsCard(page)).toBeVisible();
    expect(await measurementRows(page)).toEqual(
      AFTER_PAGING_INCIDENT_MEASUREMENTS,
    );
  });

  test("alert-overview: the same line, from the alert's own first page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE, "paged=paged");

    expect((await stripStates(page))[1]!.notes).toEqual([
      `${withUnit(2, "minutes")} after it was created`,
      `${withUnit(1, "minute")} after paging`,
    ]);
    await expect(measurementsCard(page)).toBeVisible();
    expect(await measurementRows(page)).toEqual([
      {
        name: "Time to acknowledge",
        summary: "Created → Acknowledged",
        value: withUnit(2, "minutes"),
        reason: null,
      },
      {
        name: "Time to acknowledge after paging",
        summary: "First paged → Acknowledged",
        value: withUnit(1, "minute"),
        reason: null,
      },
      {
        name: "Time to resolve",
        summary: "Created → Resolved",
        value: withUnit(9, "minutes"),
        reason: null,
      },
    ]);
  });

  test("?paged=never: nothing extra under the state, and the measurement was never reached", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "paged=never");

    expect(await stripStates(page)).toEqual(INCIDENT_PAGE.states);
    await expect(measurementsCard(page)).toBeVisible();
    expect((await measurementRows(page))[1]).toEqual({
      name: "Time to acknowledge after paging",
      summary: "First paged → Acknowledged",
      value: "Not reached",
      reason: null,
    });
  });

  test("?state=created: paged and not yet acknowledged, the strip says nothing of it yet, and the clock runs from the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "paged=paged&state=created");

    expect((await stripStates(page))[1]).toEqual({
      name: "Acknowledged",
      standing: "upcoming",
    });
    await expect(measurementsCard(page)).toBeVisible();
    expect((await measurementRows(page))[1]).toEqual({
      name: "Time to acknowledge after paging",
      summary: "First paged → Acknowledged",
      // Paged at 18:02; the clock reads 18:20.
      value: `Running for ${withUnit(18, "minutes")}`,
      reason: null,
    });
  });

  for (const theme of ["light", "dark"]) {
    for (const width of [1280, 640, 390]) {
      test(`reads well at ${width}px in the ${theme} theme`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 900 });
        await openReady(
          page,
          INCIDENT_PAGE,
          theme === "dark" ? "paged=paged&theme=dark" : "paged=paged",
        );

        const acknowledged: Locator = stateStrip(page)
          .getByRole("listitem")
          .nth(1);
        const note: Locator = acknowledged
          .getByTestId("event-state-track-note")
          .last();
        await expect(note).toHaveText(`${withUnit(2, "minutes")} after paging`);
        // Quieter than the name of the state it is said of, in both themes.
        expect(await computed(note, "color")).not.toBe(
          await computed(
            acknowledged.getByTestId("event-state-track-name"),
            "color",
          ),
        );
        // One line, on a phone's list as side by side.
        expect(
          await note.evaluate((element: Element): number => {
            return Math.round(
              element.getBoundingClientRect().height /
                parseFloat(getComputedStyle(element).lineHeight),
            );
          }),
        ).toBe(1);
        await expectNoSidewaysScroll(page, { tolerance: 1 });
      });
    }
  }
});

/*
 * ---------------------------------------------------------------------------
 * At a glance: what happened, its impact, and who is on it
 * ---------------------------------------------------------------------------
 * "Easy to see what happened, and impact. Easy to see Incident Commander and
 * Team(s)." The header names who commands the response - the roles card's
 * primary role - and who owns it, teams first; What happened (the record's
 * description and root cause) opens the left column and Affected Resources
 * the right one; and the strip in the header opens with when it was
 * declared, how long after the impact began, and by whom. Each is said once.
 * ?owners=, ?commander= and ?what= pick what there is to show (Fixture.js).
 */

/*
 * Where "+3 more" leads: the record's Owners page, which manages the whole
 * list. Add and Assign lead nowhere - they add right there, in the header.
 */
const INCIDENT_OWNERS_PATH: string = `${INCIDENT_PATH}/owners`;

// Who the roles card can give a role to: Jordan Patel (Fixture.js people).
const JORDAN_USER_ID: string = uuid("80000000", 3);
// The project's primary role, Incident Commander (Fixture.js roles).
const COMMANDER_ROLE_ID: string = uuid("76000000", 1);

/*
 * The empty place an open record shows where an avatar would be: a dashed
 * circle as big as an avatar, read as nothing.
 */
async function expectEmptyPlace(action: Locator): Promise<void> {
  const place: Locator = action.getByTestId("event-empty-place");
  await expect(place).toHaveAttribute("aria-hidden", "true");
  const look: { style: string; width: number; height: number } =
    await place.evaluate(
      (element: Element): { style: string; width: number; height: number } => {
        const box: DOMRect = element.getBoundingClientRect();
        return {
          style: getComputedStyle(element).borderTopStyle,
          width: Math.round(box.width),
          height: Math.round(box.height),
        };
      },
    );
  expect(look).toEqual({ style: "dashed", width: 24, height: 24 });
}

/*
 * Where a fact's label and its first name sit: the tops of their text, and
 * the fact's own height.
 */
async function factTextTopsInOneFrame(facts: Array<Locator>): Promise<
  Array<{
    label: number;
    value: number;
    height: number;
    labelHeight: number;
    labelBottom: number;
  }>
> {
  if (facts.length === 0) {
    return [];
  }

  const handles: Array<ElementHandle<Element>> = [];

  try {
    for (const fact of facts) {
      handles.push((await fact.elementHandle()) as ElementHandle<Element>);
    }

    return await facts[0]!.page().evaluate(
      (
        valueElements: Array<Element>,
      ): Array<{
        label: number;
        value: number;
        height: number;
        labelHeight: number;
        labelBottom: number;
      }> => {
        const textTop: (root: Element) => number = (root: Element): number => {
          const walker: TreeWalker = document.createTreeWalker(
            root,
            NodeFilter.SHOW_TEXT,
          );
          let node: Node | null = walker.nextNode();
          while (node && !(node.textContent || "").trim()) {
            node = walker.nextNode();
          }
          const range: Range = document.createRange();
          range.selectNodeContents(node!);
          return range.getBoundingClientRect().top;
        };

        return valueElements.map(
          (
            valueElement: Element,
          ): {
            label: number;
            value: number;
            height: number;
            labelHeight: number;
            labelBottom: number;
          } => {
            const item: Element = valueElement.closest("dd")!.parentElement!;
            const dt: Element = item.querySelector("dt")!;
            const dtRect: DOMRect = dt.getBoundingClientRect();
            const name: Element =
              valueElement.querySelector("[data-testid='event-person-name']") ||
              valueElement;
            return {
              label: textTop(dt),
              value: textTop(name),
              height: item.getBoundingClientRect().height,
              labelHeight: dtRect.height,
              labelBottom: dtRect.bottom,
            };
          },
        );
      },
      handles,
    );
  } finally {
    await Promise.all(
      handles.map((handle: ElementHandle<Element>): Promise<void> => {
        return handle.dispose();
      }),
    );
  }
}

function commanderFact(page: Page): Locator {
  return hero(page).getByTestId("event-commander");
}

function ownersFact(page: Page): Locator {
  return hero(page).getByTestId("event-owners");
}

// The value of a fact that is words alone, by its label.
function wordsFact(page: Page, label: string): Locator {
  return hero(page)
    .getByTestId("event-status-facts")
    .locator(":scope > div")
    .filter({ has: page.locator("dt", { hasText: label }) })
    .locator("dd");
}

// The project's teams (Fixture.js ownerTeams), as an owner row names them.
const PAYMENTS_TEAM_ID: string = uuid("81000000", 2);
const PLATFORM_TEAM_ID: string = uuid("81000000", 3);

/*
 * The Add owners list the header's Add opens - the Owners page's own list -
 * drawn over the page, under the control that opened it.
 */
function addOwnersList(page: Page): Locator {
  return page.getByRole("dialog", { name: "Add owners" });
}

// The list the header's Assign opens: the project's people, for the role.
function assignList(page: Page): Locator {
  return page.getByRole("dialog", { name: "Assign Incident Commander" });
}

// The names a people list offers, in order: people first, then teams.
async function listedNames(list: Locator): Promise<Array<string>> {
  return list
    .getByTestId("people-search-option")
    .evaluateAll((options: Array<Element>): Array<string> => {
      return options.map((option: Element): string => {
        return (
          option.querySelector(":scope > .min-w-0 > div")?.textContent || ""
        ).trim();
      });
    });
}

/*
 * A list opened from the header is whole on screen - never cut off by the
 * viewport's edge - and sits right under the control that opened it.
 */
async function expectListWhole(page: Page, list: Locator): Promise<void> {
  const viewport: { width: number; height: number } = page.viewportSize()!;
  await expect
    .poll(async (): Promise<boolean> => {
      const box: {
        x: number;
        y: number;
        width: number;
        height: number;
      } | null = await list.boundingBox();
      return Boolean(
        box &&
          box.x >= 0 &&
          box.y >= 0 &&
          box.x + box.width <= viewport.width + 0.5 &&
          box.y + box.height <= viewport.height + 0.5,
      );
    }, "the list is whole on screen")
    .toBe(true);
}

// The rows a page wrote to one table.
async function rowsWritten(
  page: Page,
  modelName: string,
): Promise<Array<RecordedWrite>> {
  return (await fixture(page)).creates.filter(
    (write: RecordedWrite): boolean => {
      return write.modelName === modelName;
    },
  );
}

/*
 * An owner row as the Owners page writes one: the record, the project and
 * the person or the team - nothing else, so the server tells the new owner
 * they were added (the row starts as an owner nobody has told yet).
 */
function expectOwnerRow(
  write: RecordedWrite | undefined,
  data: {
    recordField: string;
    recordId: string;
    ownerField: string;
    ownerId: string;
  },
): void {
  expect(Object.keys(write?.data || {})).toEqual(
    expect.arrayContaining([data.recordField, "projectId", data.ownerField]),
  );
  const row: string = JSON.stringify(write?.data);
  expect(row).toContain(data.recordId);
  expect(row).toContain(PROJECT_ID);
  expect(row).toContain(data.ownerId);
  expect(row).not.toContain("isOwnerNotified");
}

async function personKinds(fact: Locator): Promise<Array<string | null>> {
  return fact
    .getByTestId("event-owner")
    .evaluateAll((people: Array<Element>): Array<string | null> => {
      return people.map((person: Element): string | null => {
        return person.getAttribute("data-kind");
      });
    });
}

// The background a team's avatar is drawn on.
async function teamAvatarBackground(fact: Locator): Promise<string> {
  return fact
    .locator("[data-kind='team'] [aria-hidden='true'] .bg-gradient-to-br")
    .first()
    .evaluate((avatar: Element): string => {
      return getComputedStyle(avatar).backgroundImage;
    });
}

test.describe("at a glance: who is on it", () => {
  test("the incident's header names its Incident Commander and its owners, teams first, each with an avatar", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const commander: Locator = commanderFact(page);
    await expect(commander.getByTestId("event-person-name")).toHaveText([
      "Maya Chen",
    ]);
    // The avatar is decoration: a screen reader hears the name once.
    await expect(
      commander
        .getByTestId("event-commander-person")
        .locator(":scope > [aria-hidden='true']"),
    ).toHaveCount(1);
    await expect(commander.getByRole("button")).toHaveCount(0);

    const owners: Locator = ownersFact(page);
    await expect(owners.getByTestId("event-person-name")).toHaveText([
      "Checkout SRE",
      "Sam Rivera",
    ]);
    expect(await personKinds(owners)).toEqual(["team", "user"]);
    // All of them are shown: nothing to follow to the rest.
    await expect(owners.getByRole("link")).toHaveCount(0);

    // The roles card names the same person.
    await expect(
      card(page, "Incident Roles").getByText("Maya Chen").first(),
    ).toBeVisible();

    const reads: Array<RecordedModelRequest> = (await fixture(page))
      .listRequests;
    // The header asks nobody who holds the role: the roles card tells it.
    expect(
      reads.filter((read: RecordedModelRequest): boolean => {
        return read.modelName === "IncidentMember";
      }),
      "role holders, read by the roles card alone",
    ).toHaveLength(1);
    // Both owner lists, this incident's, oldest first.
    for (const modelName of ["IncidentOwnerTeam", "IncidentOwnerUser"]) {
      const ownerReads: Array<RecordedModelRequest> = reads.filter(
        (read: RecordedModelRequest): boolean => {
          return read.modelName === modelName;
        },
      );
      expect(ownerReads, modelName).toHaveLength(1);
      expect(Object.keys(ownerReads[0]?.query || {}).sort()).toEqual([
        "incidentId",
        "projectId",
      ]);
      expect(JSON.stringify(ownerReads[0]?.query)).toContain(INCIDENT_ID);
      expect(ownerReads[0]?.sort).toEqual({ createdAt: "ASC" });
    }
    await expectNoErrorStates(page);
  });

  test("?commander=none&state=ongoing: the empty place and Assign, which opens the project's people right under it and gives the role there", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "commander=none&state=ongoing");

    const commander: Locator = commanderFact(page);
    // Said once: the place and its action, not "Not assigned" beside them.
    await expect(commander).toHaveText("Assign");
    await expect(commander.getByTestId("event-person-name")).toHaveCount(0);

    // Visibly "Assign"; heard as which role it gives, and that it opens a list.
    const assign: Locator = commander.getByRole("button", {
      name: "Assign Incident Commander",
    });
    await expect(assign).toHaveText("Assign");
    await expect(assign).toHaveAttribute(
      "data-testid",
      "event-commander-assign",
    );
    await expect(assign).toHaveAttribute("aria-haspopup", "dialog");
    await expect(assign).toHaveAttribute("aria-expanded", "false");
    await expectEmptyPlace(assign);
    await screenshotElement(hero(page), "incident-commander-not-assigned");

    await assign.click();

    /*
     * The project's people, right under Assign, the cursor in its search
     * box - the role is given here, not in the roles card further down.
     */
    const list: Locator = assignList(page);
    await expect(list).toBeVisible();
    await expect(assign).toHaveAttribute("aria-expanded", "true");
    await expect(
      list.getByRole("combobox", { name: "Search people..." }),
    ).toBeFocused();
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .toEqual(["Alex Kim", "Jordan Patel", "Maya Chen", "Sam Rivera"]);
    const [control, popup] = (await boxesInOneFrame([assign, list])) as [
      FrameBox,
      FrameBox,
    ];
    expect(popup.y, "under Assign").toBeGreaterThanOrEqual(
      control.y + control.height - 0.5,
    );
    expect(popup.y - (control.y + control.height)).toBeLessThanOrEqual(12);
    await expectListWhole(page, list);
    await expect(
      card(page, "Incident Roles").getByRole("combobox", {
        name: "Incident Commander",
      }),
    ).toHaveCount(0);
    await page.mouse.move(0, 0);
    await screenshotBetween(
      page,
      hero(page),
      list,
      "incident-commander-assign-list",
    );

    // One pick gives the role: the header names them at once, the list closes.
    const rolesReadsBefore: number = await feedReads(page, "IncidentMember");
    const feedReadsBefore: number = await feedReads(page, "IncidentFeed");
    await list.getByRole("option", { name: /Jordan Patel/ }).click();

    await expect(commander.getByTestId("event-person-name")).toHaveText([
      "Jordan Patel",
    ]);
    await expect(list).toHaveCount(0);
    // The keyboard stays where it was: on the commander.
    await expect(commander).toBeFocused();

    const given: Array<RecordedWrite> = await rowsWritten(
      page,
      "IncidentMember",
    );
    expect(given).toHaveLength(1);
    const row: string = JSON.stringify(given[0]?.data);
    expect(row).toContain(INCIDENT_ID);
    expect(row).toContain(PROJECT_ID);
    expect(row).toContain(JORDAN_USER_ID);
    expect(row).toContain(COMMANDER_ROLE_ID);

    // The roles card and the feed read again, and name them too.
    await expect
      .poll(async (): Promise<number> => {
        return feedReads(page, "IncidentMember");
      })
      .toBeGreaterThan(rolesReadsBefore);
    await expect
      .poll(async (): Promise<number> => {
        return feedReads(page, "IncidentFeed");
      })
      .toBeGreaterThan(feedReadsBefore);
    await expect(
      card(page, "Incident Roles").getByText("Jordan Patel").first(),
    ).toBeVisible();
    // Nobody left the page.
    expect(new URL(page.url()).pathname).toBe(INCIDENT_PATH);
    await page.mouse.move(0, 0);
    await screenshotElement(hero(page), "incident-commander-assigned");
    await expectNoErrorStates(page);
  });

  test("?commander=none&state=ongoing: Assign works from the keyboard - Escape closes the list, a search and Enter give the role", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "commander=none&state=ongoing");

    const assign: Locator = commanderFact(page).getByRole("button", {
      name: "Assign Incident Commander",
    });
    await assign.focus();
    await page.keyboard.press("Enter");

    const list: Locator = assignList(page);
    const search: Locator = list.getByRole("combobox", {
      name: "Search people...",
    });
    await expect(search).toBeFocused();

    // Escape closes it, and the keyboard is back on Assign.
    await page.keyboard.press("Escape");
    await expect(list).toHaveCount(0);
    await expect(assign).toBeFocused();
    expect(await rowsWritten(page, "IncidentMember")).toEqual([]);

    // Opened again, a search narrows it and Enter gives the role.
    await page.keyboard.press("Enter");
    await expect(search).toBeFocused();
    await page.keyboard.type("Maya");
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .toEqual(["Maya Chen"]);
    await page.keyboard.press("Enter");

    await expect(
      commanderFact(page).getByTestId("event-person-name"),
    ).toHaveText(["Maya Chen"]);
    await expect(list).toHaveCount(0);
    await expect(commanderFact(page)).toBeFocused();
    const given: Array<RecordedWrite> = await rowsWritten(
      page,
      "IncidentMember",
    );
    expect(given).toHaveLength(1);
    expect(JSON.stringify(given[0]?.data)).toContain(MAYA_ID);
  });

  test("?commander=none&state=ongoing&fail=role-assign: a refused Assign says why in the list, and nobody is named", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "commander=none&state=ongoing&fail=role-assign",
    );

    const commander: Locator = commanderFact(page);
    await commander
      .getByRole("button", { name: "Assign Incident Commander" })
      .click();
    const list: Locator = assignList(page);
    await list.getByRole("option", { name: /Jordan Patel/ }).click();

    // The server's reason, in the list, which stays open for another pick.
    await expect(list.getByRole("alert")).toHaveText(
      "This user already has this role.",
    );
    await expect(list).toBeVisible();
    await expect(commander.getByTestId("event-person-name")).toHaveCount(0);
    await expect(
      commander.getByRole("button", { name: "Assign Incident Commander" }),
    ).toBeVisible();
    await page.mouse.move(0, 0);
    await screenshotBetween(
      page,
      hero(page),
      list,
      "incident-commander-assign-refused",
    );
  });

  test("Assign and Add are offered only to a reader who may give the role or add an owner", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * Allowed to add people as an incident's owners and nothing else
     * (?role=owner-people): Add, but no Assign.
     */
    // Its cards that read what this role may not read wait on nothing.
    await openReady(
      page,
      INCIDENT_PAGE,
      "commander=none&owners=none&state=ongoing&role=owner-people",
      [],
    );
    await expect(commanderFact(page)).toHaveText("Not assigned");
    await expect(commanderFact(page).getByRole("button")).toHaveCount(0);
    await expect(
      ownersFact(page).getByRole("button", { name: "Add owners" }),
    ).toBeVisible();

    /*
     * Before the permissions have arrived (?role=loading), neither: nothing
     * is offered that the server may refuse.
     */
    await openReady(
      page,
      INCIDENT_PAGE,
      "commander=none&owners=none&state=ongoing&role=loading",
      [],
    );
    await expect(commanderFact(page)).toHaveText("Not assigned");
    await expect(ownersFact(page)).toHaveText("None");
    await expect(
      hero(page).getByRole("button", { name: "Add owners" }),
    ).toHaveCount(0);
    await expect(
      hero(page).getByRole("button", { name: "Assign Incident Commander" }),
    ).toHaveCount(0);
  });

  test("a name sits where any fact's words do - under its label, level with the words beside it - and an avatar makes no fact taller", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const query of [
      "state=ongoing",
      // Assign and Add, in the empty places.
      "state=ongoing&commander=none&owners=none",
    ]) {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openReady(page, INCIDENT_EPISODE_PAGE, query);
      await waitForProductionFont(page);

      // The rule that groups it: a fact of words, in the same row.
      const [words, ...otherFactTops] = await factTextTopsInOneFrame([
        wordsFact(page, "Grouping"),
        commanderFact(page),
        ownersFact(page),
      ]);

      for (const tops of otherFactTops) {
        expect(
          Math.abs(tops.label - words!.label),
          `${query}: the labels share a line`,
        ).toBeLessThanOrEqual(0.5);
        expect(
          Math.abs(tops.value - words!.value),
          `${query}: the name is level with the words beside it`,
        ).toBeLessThanOrEqual(0.5);
      }

      /*
       * One person, or an empty place, is one 20px line: the 24px avatar
       * does not grow it. (The value's own box: the fact's dd also holds
       * the space under it, before the next row of facts.)
       */
      const commanderHeight: number = await commanderFact(page).evaluate(
        (value: Element): number => {
          return value.getBoundingClientRect().height;
        },
      );
      expect(
        commanderHeight,
        `${query}: the commander's line`,
      ).toBeLessThanOrEqual(20.5);
    }
  });

  test("?commander=none: a resolved incident says only that nobody held the role", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "commander=none");

    await expect(commanderFact(page)).toHaveText("Not assigned");
    await expect(commanderFact(page).getByRole("button")).toHaveCount(0);
  });

  test("?owners=none&state=ongoing: the empty place and Add, which opens the Add owners list right under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "owners=none&state=ongoing");

    const owners: Locator = ownersFact(page);
    // Said once: the place and its action, not "None" beside them.
    await expect(owners.getByText("None", { exact: true })).toHaveCount(0);

    // Visibly "Add" after "Owners"; heard as what it adds, and that it opens a list.
    const add: Locator = owners.getByRole("button", { name: "Add owners" });
    await expect(add).toHaveAttribute("data-testid", "event-owners-add");
    await expect(add).toHaveAttribute("aria-haspopup", "dialog");
    await expect(
      add.locator(":scope > [aria-hidden='true']").last(),
    ).toHaveText("Add");
    await expectEmptyPlace(add);
    await expect(owners.getByRole("link")).toHaveCount(0);
    await screenshotElement(hero(page), "incident-owners-none");

    await add.click();

    /*
     * The Owners page's own list, right under Add, the cursor in its search
     * box: the project's people, then its teams, each by name.
     */
    const list: Locator = addOwnersList(page);
    await expect(list).toBeVisible();
    await expect(
      list.getByRole("combobox", { name: "Search people or teams..." }),
    ).toBeFocused();
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .toEqual([
        "Alex Kim",
        "Jordan Patel",
        "Maya Chen",
        "Sam Rivera",
        "Checkout SRE",
        "Database Reliability",
        "Payments",
        "Platform",
      ]);
    const [control, popup] = (await boxesInOneFrame([add, list])) as [
      FrameBox,
      FrameBox,
    ];
    expect(popup.y, "under Add").toBeGreaterThanOrEqual(
      control.y + control.height - 0.5,
    );
    expect(popup.y - (control.y + control.height)).toBeLessThanOrEqual(12);
    expect(new URL(page.url()).pathname).toBe(INCIDENT_PATH);
    await expect(page.getByTestId("stub-page")).toHaveCount(0);
    await page.mouse.move(0, 0);
    await screenshotBetween(page, hero(page), list, "incident-owners-add-list");
  });

  test("?owners=none&state=ongoing: one click adds an owner, the header names them at once, and the list stays open for the next", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "owners=none&state=ongoing");

    const owners: Locator = ownersFact(page);
    const feedReadsBefore: number = await feedReads(page, "IncidentFeed");
    await owners.getByRole("button", { name: "Add owners" }).click();
    const list: Locator = addOwnersList(page);

    // A team: named where Add was, the list still open, saying what it did.
    await list.getByRole("option", { name: /Payments/ }).click();
    await expect(owners.getByTestId("event-person-name")).toHaveText([
      "Payments",
    ]);
    await expect(list.getByTestId("people-search-notice-done")).toHaveText(
      "Added Payments.",
    );
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .not.toContain("Payments");
    // The list followed Add down to the line after the new owner, and is lit with it.
    const more: Locator = owners.getByRole("button", { name: "Add owners" });
    await expect(more).toHaveAttribute("data-testid", "event-owners-add-more");
    await expect(more).toHaveAttribute("aria-expanded", "true");

    // Then a person: teams first, each by name.
    await list.getByRole("option", { name: /Jordan Patel/ }).click();
    await expect(owners.getByTestId("event-person-name")).toHaveText([
      "Payments",
      "Jordan Patel",
    ]);
    await expect(list.getByTestId("people-search-notice-done")).toHaveText(
      "Added Jordan Patel.",
    );
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .toEqual([
        "Alex Kim",
        "Maya Chen",
        "Sam Rivera",
        "Checkout SRE",
        "Database Reliability",
        "Platform",
      ]);
    await page.mouse.move(0, 0);
    await screenshotBetween(page, hero(page), list, "incident-owners-added");

    // One row each, as the Owners page writes them; the server tells them.
    const teams: Array<RecordedWrite> = await rowsWritten(
      page,
      "IncidentOwnerTeam",
    );
    const users: Array<RecordedWrite> = await rowsWritten(
      page,
      "IncidentOwnerUser",
    );
    expect(teams).toHaveLength(1);
    expect(users).toHaveLength(1);
    expectOwnerRow(teams[0], {
      recordField: "incidentId",
      recordId: INCIDENT_ID,
      ownerField: "teamId",
      ownerId: PAYMENTS_TEAM_ID,
    });
    expectOwnerRow(users[0], {
      recordField: "incidentId",
      recordId: INCIDENT_ID,
      ownerField: "userId",
      ownerId: JORDAN_USER_ID,
    });
    // The feed reads again: it says who added them.
    await expect
      .poll(async (): Promise<number> => {
        return feedReads(page, "IncidentFeed");
      })
      .toBeGreaterThan(feedReadsBefore);

    // Escape closes the list, and the keyboard is on Add, after the owners.
    await page.keyboard.press("Escape");
    await expect(list).toHaveCount(0);
    await expect(more).toBeFocused();
    await expect(more).toHaveAttribute("aria-expanded", "false");
    expect(new URL(page.url()).pathname).toBe(INCIDENT_PATH);
    await expectNoErrorStates(page);
  });

  test("?state=ongoing&fail=owner-add: a refused owner is said in the list, and the header reads the owners again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "state=ongoing&fail=owner-add");

    const owners: Locator = ownersFact(page);
    const readsBefore: number = await feedReads(page, "IncidentOwnerUser");
    await owners.getByRole("button", { name: "Add owners" }).click();
    const list: Locator = addOwnersList(page);
    await list.getByRole("option", { name: /Jordan Patel/ }).click();

    await expect(list.getByRole("alert")).toHaveText(
      "This user is already an owner of this incident.",
    );
    await expect(list.getByTestId("people-search-notice-done")).toHaveCount(0);
    // Still on offer, and the header shows the owners as they are.
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .toContain("Jordan Patel");
    await expect(owners.getByTestId("event-person-name")).toHaveText([
      "Checkout SRE",
      "Sam Rivera",
    ]);
    await expect
      .poll(async (): Promise<number> => {
        return feedReads(page, "IncidentOwnerUser");
      })
      .toBeGreaterThan(readsBefore);
    await page.mouse.move(0, 0);
    await screenshotBetween(
      page,
      hero(page),
      list,
      "incident-owners-add-refused",
    );
  });

  test("?role=owner-people: the list offers the people a reader may add, and names Teams locked, with why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_PAGE,
      "owners=none&state=ongoing&role=owner-people",
      [],
    );

    await ownersFact(page).getByRole("button", { name: "Add owners" }).click();
    const list: Locator = addOwnersList(page);
    await expect
      .poll(async (): Promise<Array<string>> => {
        return listedNames(list);
      })
      .toEqual(["Alex Kim", "Jordan Patel", "Maya Chen", "Sam Rivera"]);

    // No team on offer: Teams is named under the people, locked, with why.
    await expect(
      list.locator("[data-testid='people-search-option'][data-kind='team']"),
    ).toHaveCount(0);
    const locked: Locator = list.getByTestId("people-search-locked-kind");
    await expect(locked).toHaveCount(1);
    await expect(locked).toHaveAttribute("data-kind", "team");
    await expect(list.getByRole("group", { name: "Teams" })).toHaveAttribute(
      "data-testid",
      "people-search-locked-kind",
    );
    await expect(
      locked.getByTestId("people-search-locked-reason"),
    ).toContainText("You do not have permission to add teams as owners.");
    await page.mouse.move(0, 0);
    await screenshotBetween(
      page,
      hero(page),
      list,
      "incident-owners-add-teams-locked",
    );

    // A person is added all the same.
    await list.getByRole("option", { name: /Alex Kim/ }).click();
    await expect(ownersFact(page).getByTestId("event-person-name")).toHaveText([
      "Alex Kim",
    ]);
    expectOwnerRow((await rowsWritten(page, "IncidentOwnerUser"))[0], {
      recordField: "incidentId",
      recordId: INCIDENT_ID,
      ownerField: "userId",
      ownerId: ALEX_ID,
    });
  });

  /*
   * The list opened from the header is whole wherever the header is: at a
   * desk, on a phone - where it opens low on the screen and the page makes
   * room for it - and in the dark theme.
   */
  for (const [width, theme] of [
    [1280, "light"],
    [1280, "dark"],
    [390, "light"],
    [390, "dark"],
  ] as Array<[number, string]>) {
    test(`the Add owners and Assign lists open whole under their control (${width}px, ${theme})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await openReady(
        page,
        INCIDENT_PAGE,
        `owners=none&commander=none&state=ongoing${
          theme === "dark" ? "&theme=dark" : ""
        }`,
      );
      await waitForProductionFont(page);

      for (const [control, list, name] of [
        [
          ownersFact(page).getByRole("button", { name: "Add owners" }),
          addOwnersList(page),
          "owners-add",
        ],
        [
          commanderFact(page).getByRole("button", {
            name: "Assign Incident Commander",
          }),
          assignList(page),
          "commander-assign",
        ],
      ] as Array<[Locator, Locator, string]>) {
        await control.click();
        await expect(list).toBeVisible();
        await expect
          .poll(async (): Promise<number> => {
            return (await listedNames(list)).length;
          })
          .toBeGreaterThan(0);
        await expectListWhole(page, list);
        const [controlBox, listBox] = (await boxesInOneFrame([
          control,
          list,
        ])) as [FrameBox, FrameBox];
        expect(listBox.y, `${name}: under its control`).toBeGreaterThanOrEqual(
          controlBox.y + controlBox.height - 0.5,
        );
        // Lit while its list is open.
        await expect(control).toHaveAttribute("aria-expanded", "true");
        const surface: string = await list.evaluate(
          (element: Element): string => {
            return getComputedStyle(element).backgroundColor;
          },
        );
        if (theme === "dark") {
          expect(surface, `${name}: a dark surface`).not.toBe(
            "rgb(255, 255, 255)",
          );
        } else {
          expect(surface).toBe("rgb(255, 255, 255)");
        }
        await page.mouse.move(0, 0);
        await page.screenshot({
          path: path.join(
            SCREENSHOTS,
            `incident-header-${name}-list-${width}-${theme}-synthetic.png`,
          ),
          animations: "disabled",
        });
        await page.keyboard.press("Escape");
        await expect(list).toHaveCount(0);
      }
    });
  }

  /*
   * Each list's search box holds its whole placeholder in the languages
   * with the longest words (UI review): the Assign list's first words,
   * "Search people by name or email", ran past the box in eight languages,
   * German, French and Spanish among them, and the Add owners list's French
   * one too. Measured as drawn, in the box's own font, against its room.
   */
  test("each list's search box holds its whole placeholder in German, French and Spanish", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["de", "fr", "es"]) {
      await open(
        page,
        INCIDENT_PATH,
        `owners=none&commander=none&state=ongoing&lang=${language}`,
      );
      const add: Locator = ownersFact(page).getByTestId("event-owners-add");
      await expect(add).toBeVisible({ timeout: 30000 });
      await waitForProductionFont(page);

      for (const control of [
        add,
        commanderFact(page).getByTestId("event-commander-assign"),
      ]) {
        await control.click();
        const search: Locator = page
          .getByTestId("people-search-popup")
          .getByTestId("people-search-input");
        await expect(search).toBeFocused();

        const fit: { text: string; width: number; room: number } =
          await search.evaluate(
            (
              input: HTMLInputElement,
            ): { text: string; width: number; room: number } => {
              const style: CSSStyleDeclaration = getComputedStyle(input);
              const context: CanvasRenderingContext2D = document
                .createElement("canvas")
                .getContext("2d")!;
              context.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
              return {
                text: input.placeholder,
                width: context.measureText(input.placeholder).width,
                // Not from clientWidth: Firefox and, from 161, Chromium count an input's without its padding.
                room:
                  input.offsetWidth -
                  parseFloat(style.borderLeftWidth) -
                  parseFloat(style.borderRightWidth) -
                  parseFloat(style.paddingLeft) -
                  parseFloat(style.paddingRight),
              };
            },
          );

        // Translated, not the English words.
        expect(fit.text).not.toMatch(/^Search people/);
        expect(fit.width, `${language}: "${fit.text}"`).toBeLessThanOrEqual(
          fit.room,
        );
        await page.keyboard.press("Escape");
        await expect(page.getByTestId("people-search-popup")).toHaveCount(0);
      }
    }
  });

  /*
   * A control a few pixels narrower than its words breaks them wherever a
   * line may break: between the two words of Swedish's Add, and between any
   * two characters of Japanese and Chinese.
   */
  test("Assign and Add keep their words on one line where they could break: Norwegian, Swedish, Japanese and Chinese", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(90000);

    for (const language of ["no", "sv", "ja", "zh-CN", "zh-TW"]) {
      for (const [query, controls] of [
        [
          "owners=none&commander=none&state=ongoing",
          ["event-commander-assign", "event-owners-add"],
        ],
        ["state=ongoing", ["event-owners-add-more"]],
      ] as Array<[string, Array<string>]>) {
        await open(page, INCIDENT_PATH, `${query}&lang=${language}`);

        for (const control of controls) {
          const words: Locator = hero(page)
            .getByTestId(control)
            .locator("span:not(.sr-only)")
            .last();
          await expect(words).toBeVisible({ timeout: 30000 });
          await waitForProductionFont(page);

          const drawn: { text: string; lines: number } = await words.evaluate(
            (element: Element): { text: string; lines: number } => {
              const range: Range = document.createRange();
              range.selectNodeContents(element);
              return {
                text: element.textContent || "",
                lines: new Set(
                  Array.from(range.getClientRects()).map(
                    (line: DOMRect): number => {
                      return Math.round(line.top);
                    },
                  ),
                ).size,
              };
            },
          );

          // Translated, not the English words.
          expect(drawn.text).not.toMatch(/^(Assign|Add)$/);
          expect(drawn.lines, `${language}: "${drawn.text}"`).toBe(1);
        }
      }
    }
  });

  test("?owners=none: a resolved incident says only None", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "owners=none");

    await expect(ownersFact(page)).toHaveText("None");
    await expect(ownersFact(page).getByRole("link")).toHaveCount(0);
  });

  test("?owners=many: three in the header, teams first by name, and +3 more opens the Owners page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "owners=many");

    const owners: Locator = ownersFact(page);
    // Added people first; the header puts teams first, each by name.
    await expect(owners.getByTestId("event-person-name")).toHaveText([
      "Checkout SRE",
      "Database Reliability",
      "Platform",
    ]);
    expect(await personKinds(owners)).toEqual(["team", "team", "team"]);

    const more: Locator = owners.getByRole("link", { name: "+3 more" });
    await expect(more).toHaveAttribute("href", INCIDENT_OWNERS_PATH);
    await screenshotElement(hero(page), "incident-owners-many");

    await more.click();
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "INCIDENT_VIEW_OWNERS",
    );
  });

  test("an alert names its owners and no commander: alerts have no roles", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_PAGE);

    await expect(ownersFact(page).getByTestId("event-person-name")).toHaveText([
      "Payments",
    ]);
    expect(await personKinds(ownersFact(page))).toEqual(["team"]);
    await expect(commanderFact(page)).toHaveCount(0);

    const reads: Array<RecordedModelRequest> = (await fixture(page))
      .listRequests;
    for (const modelName of ["AlertOwnerTeam", "AlertOwnerUser"]) {
      const ownerReads: Array<RecordedModelRequest> = reads.filter(
        (read: RecordedModelRequest): boolean => {
          return read.modelName === modelName;
        },
      );
      expect(ownerReads, modelName).toHaveLength(1);
      expect(JSON.stringify(ownerReads[0]?.query)).toContain(ALERT_ID);
    }
  });

  for (const [eventPage, ownerModels, recordId] of [
    [
      INCIDENT_EPISODE_PAGE,
      ["IncidentEpisodeOwnerTeam", "IncidentEpisodeOwnerUser"],
      INCIDENT_EPISODE_ID,
    ],
    [
      ALERT_EPISODE_PAGE,
      ["AlertEpisodeOwnerTeam", "AlertEpisodeOwnerUser"],
      ALERT_EPISODE_ID,
    ],
  ] as Array<[EventPage, Array<string>, string]>) {
    test(`${eventPage.name} names its owners, read for the episode itself`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);

      const reads: Array<RecordedModelRequest> = (await fixture(page))
        .listRequests;
      for (const modelName of ownerModels) {
        const ownerReads: Array<RecordedModelRequest> = reads.filter(
          (read: RecordedModelRequest): boolean => {
            return read.modelName === modelName;
          },
        );
        expect(ownerReads, modelName).toHaveLength(1);
        expect(JSON.stringify(ownerReads[0]?.query)).toContain(recordId);
      }

      if (eventPage === INCIDENT_EPISODE_PAGE) {
        // An incident episode has roles too: its commander leads.
        await expect(
          commanderFact(page).getByTestId("event-person-name"),
        ).toHaveText(["Maya Chen"]);
      } else {
        await expect(commanderFact(page)).toHaveCount(0);
      }
    });
  }

  test("an incident episode nobody commands: Assign gives the episode's commander right there", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(
      page,
      INCIDENT_EPISODE_PAGE,
      "commander=none&state=ongoing",
    );

    const assign: Locator = commanderFact(page).getByRole("button", {
      name: "Assign Incident Commander",
    });
    await expectEmptyPlace(assign);
    await assign.click();

    const list: Locator = assignList(page);
    await expect(
      list.getByRole("combobox", { name: "Search people..." }),
    ).toBeFocused();
    await list.getByRole("option", { name: /Jordan Patel/ }).click();

    await expect(
      commanderFact(page).getByTestId("event-person-name"),
    ).toHaveText(["Jordan Patel"]);
    await expect(list).toHaveCount(0);

    // The episode's own role row, not the incident's.
    expect(await rowsWritten(page, "IncidentMember")).toEqual([]);
    const given: Array<RecordedWrite> = await rowsWritten(
      page,
      "IncidentEpisodeRoleMember",
    );
    expect(given).toHaveLength(1);
    const row: string = JSON.stringify(given[0]?.data);
    expect(row).toContain(INCIDENT_EPISODE_ID);
    expect(row).toContain(JORDAN_USER_ID);
    expect(row).toContain(COMMANDER_ROLE_ID);
    // The episode's roles card names them too.
    await expect(
      card(page, "Episode Roles").getByText("Jordan Patel").first(),
    ).toBeVisible();
    await expectNoErrorStates(page);
  });

  /*
   * Every overview that names its owners adds one right there: an alert,
   * both episodes and a scheduled maintenance event, each to its own owner
   * table, its feed read again.
   */
  for (const [
    eventPage,
    query,
    ownerModel,
    recordField,
    recordId,
    feedModel,
    named,
  ] of [
    [
      ALERT_PAGE,
      "state=ongoing",
      "AlertOwnerTeam",
      "alertId",
      ALERT_ID,
      "AlertFeed",
      ["Payments", "Platform"],
    ],
    [
      INCIDENT_EPISODE_PAGE,
      "state=ongoing",
      "IncidentEpisodeOwnerTeam",
      "incidentEpisodeId",
      INCIDENT_EPISODE_ID,
      "IncidentEpisodeFeed",
      ["Checkout SRE", "Platform", "Sam Rivera"],
    ],
    [
      ALERT_EPISODE_PAGE,
      "state=ongoing",
      "AlertEpisodeOwnerTeam",
      "alertEpisodeId",
      ALERT_EPISODE_ID,
      "AlertEpisodeFeed",
      ["Payments", "Platform"],
    ],
    [
      SCHEDULED_MAINTENANCE_PAGE,
      "",
      "ScheduledMaintenanceOwnerTeam",
      "scheduledMaintenanceId",
      SCHEDULED_MAINTENANCE_ID,
      "ScheduledMaintenanceFeed",
      ["Database Reliability", "Platform", "Jordan Patel"],
    ],
  ] as Array<
    [EventPage, string, string, string, string, string, Array<string>]
  >) {
    test(`${eventPage.name}: Add adds an owner right there, and the header names them at once`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage, query);

      const owners: Locator = ownersFact(page);
      const feedReadsBefore: number = await feedReads(page, feedModel);
      await owners.getByRole("button", { name: "Add owners" }).click();
      const list: Locator = addOwnersList(page);
      await expect(list).toBeVisible();
      await list.getByRole("option", { name: /Platform/ }).click();

      await expect(list.getByTestId("people-search-notice-done")).toHaveText(
        "Added Platform.",
      );
      await expect(owners.getByTestId("event-person-name")).toHaveText(named);
      const written: Array<RecordedWrite> = await rowsWritten(page, ownerModel);
      expect(written).toHaveLength(1);
      expectOwnerRow(written[0], {
        recordField,
        recordId,
        ownerField: "teamId",
        ownerId: PLATFORM_TEAM_ID,
      });
      await expect
        .poll(async (): Promise<number> => {
          return feedReads(page, feedModel);
        })
        .toBeGreaterThan(feedReadsBefore);
      expect(new URL(page.url()).pathname).toBe(eventPage.path);
      await page.mouse.move(0, 0);
      await screenshotBetween(
        page,
        hero(page),
        list,
        `${eventPage.name}-owners-added`,
      );
      await expectNoErrorStates(page);
    });
  }
});

test.describe("at a glance: what happened", () => {
  test("What happened opens the incident's left column: its description, then its root cause, above the AI investigation", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const whatHappened: Locator = whatHappenedCard(page);
    await expect(
      whatHappened.getByTestId("what-happened-description"),
    ).toHaveText(INCIDENT_PAGE.whatHappened!.description);
    const rootCause: Locator = whatHappened.getByRole("region", {
      name: "Root cause",
    });
    await expect(
      rootCause.getByTestId("what-happened-root-cause-value"),
    ).toHaveText(INCIDENT_PAGE.whatHappened!.rootCause!);
    // Short texts: nothing to open.
    await expect(
      whatHappened.getByRole("button", { name: "Show more" }),
    ).toHaveCount(0);

    // Under the header, leading the Overview & Timeline column above the feed.
    await expectAbove(
      hero(page),
      whatHappened,
      "the header before What happened",
    );
    await expectAbove(
      whatHappened,
      card(page, INCIDENT_PAGE.feed),
      "What happened before Incident Feed",
    );
    const [left, feedBox] = (await documentBoxes(page, [
      whatHappened,
      card(page, INCIDENT_PAGE.feed),
    ])) as [Box, Box];
    expect(Math.abs(left.x - feedBox.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(left.width - feedBox.width)).toBeLessThanOrEqual(1);

    // The page's one read of the incident carried both.
    const read: RecordedModelRequest | undefined = (
      await fixture(page)
    ).getItemRequests.find((request: RecordedModelRequest): boolean => {
      return (
        request.modelName === "Incident" &&
        request.id === INCIDENT_ID &&
        Boolean(request.select && "rootCause" in request.select)
      );
    });
    expect(read?.select).toEqual(
      expect.objectContaining({ description: true, rootCause: true }),
    );
    await screenshotElement(whatHappened, "incident-what-happened");
  });

  test("?what=empty: says there is nothing yet, and keeps Edit to write it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "what=empty");

    const whatHappened: Locator = whatHappenedCard(page);
    await expect(
      whatHappened.getByTestId("what-happened-description-empty"),
    ).toHaveText("No description yet.");
    await expect(
      whatHappened.getByTestId("what-happened-root-cause-empty"),
    ).toHaveText("Not identified yet.");
    await expect(
      whatHappened
        .getByTestId("card-header-actions")
        .getByRole("button", { name: "Edit" }),
    ).toBeEnabled();
    await screenshotElement(whatHappened, "incident-what-happened-empty");
  });

  test("?what=long: each text shows its first lines and opens with Show more", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "what=long");

    const whatHappened: Locator = whatHappenedCard(page);
    const description: Locator = whatHappened.getByTestId(
      "what-happened-description",
    );
    const frame: Locator = description.getByTestId(
      "what-happened-description-text",
    );
    const more: Locator = description.getByRole("button", {
      name: "Show more",
    });
    await expect(more).toHaveAttribute("aria-expanded", "false");
    const collapsed: Box = await documentBox(frame);
    // About six lines (max-h-36), the rest faded under the last one...
    expect(collapsed.height).toBeLessThanOrEqual(145);
    // ...and still in the page for a screen reader.
    await expect(frame).toContainText("Support received 41 tickets");
    await screenshotElement(whatHappened, "incident-what-happened-long");

    await more.click();
    const less: Locator = description.getByRole("button", {
      name: "Show less",
    });
    await expect(less).toHaveAttribute("aria-expanded", "true");
    expect((await documentBox(frame)).height).toBeGreaterThan(
      collapsed.height + 40,
    );
    await screenshotElement(whatHappened, "incident-what-happened-long-open");

    await less.click();
    await expect(more).toHaveAttribute("aria-expanded", "false");
    expect((await documentBox(frame)).height).toBeLessThanOrEqual(145);

    // The root cause folds on its own.
    await expect(
      whatHappened
        .getByTestId("what-happened-root-cause-value")
        .getByRole("button", { name: "Show more" }),
    ).toHaveAttribute("aria-expanded", "false");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("Edit writes the description and the root cause in one dialog, and the card shows what was saved", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE, "what=empty");

    const whatHappened: Locator = whatHappenedCard(page);
    await whatHappened
      .getByTestId("card-header-actions")
      .getByRole("button", { name: "Edit" })
      .click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Edit what happened",
    });
    await expect(dialog).toBeVisible();
    // Where the description is read: wherever the incident is public.
    await expect(dialog).toContainText(
      "Shown on the status pages this incident appears on.",
    );
    await expect(dialog).toContainText("Why it happened, once you know.");

    const editors: Locator = dialog.locator('[contenteditable="true"]');
    await expect(editors).toHaveCount(2);
    await editors.nth(0).click();
    await page.keyboard.type("Checkout timed out for shoppers in the EU");
    await editors.nth(1).click();
    await page.keyboard.type("The connection pool was cut to ten");

    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Save Changes" })
      .click();
    await expect(dialog).toHaveCount(0);

    const saves: Array<RecordedWrite> = (await fixture(page)).creates.filter(
      (write: RecordedWrite): boolean => {
        return write.modelName === "Incident";
      },
    );
    expect(saves).toHaveLength(1);
    expect(JSON.stringify(saves[0]?.data)).toContain(
      "Checkout timed out for shoppers in the EU",
    );
    expect(JSON.stringify(saves[0]?.data)).toContain(
      "The connection pool was cut to ten",
    );

    // The page read the incident again: the card says what was saved.
    await expect(
      whatHappened.getByTestId("what-happened-description"),
    ).toHaveText("Checkout timed out for shoppers in the EU");
    await expect(
      whatHappened.getByTestId("what-happened-root-cause-value"),
    ).toHaveText("The connection pool was cut to ten");
    await expectNoErrorStates(page);
  });

  for (const eventPage of [
    ALERT_PAGE,
    INCIDENT_EPISODE_PAGE,
    ALERT_EPISODE_PAGE,
  ]) {
    test(`${eventPage.name} leads with What happened too`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, eventPage);

      const whatHappened: Locator = whatHappenedCard(page);
      await expect(
        whatHappened.getByTestId("what-happened-description"),
      ).toHaveText(eventPage.whatHappened!.description);
      await expect(
        whatHappened.getByTestId("what-happened-root-cause-empty"),
      ).toHaveText("Not identified yet.");
      await expectAbove(
        hero(page),
        whatHappened,
        "the header before What happened",
      );

      /*
       * Its edit dialog says the description is public where it is: an
       * incident episode's shows on the status pages it appears on; an
       * alert's and an alert episode's nowhere outside OneUptime.
       */
      await whatHappened
        .getByTestId("card-header-actions")
        .getByRole("button", { name: "Edit" })
        .click();
      const dialog: Locator = page.getByRole("dialog", {
        name: "Edit what happened",
      });
      await expect(dialog).toContainText("Why it happened, once you know.");
      if (eventPage === INCIDENT_EPISODE_PAGE) {
        await expect(dialog).toContainText(
          "Shown on the status pages this episode appears on.",
        );
      } else {
        await expect(dialog).not.toContainText("status pages");
      }
      await dialog
        .getByTestId("modal-footer")
        .getByRole("button", { name: "Cancel" })
        .click();
      await expect(dialog).toHaveCount(0);
      // Nothing else in the left column comes first.
      const [left, feed] = (await documentBoxes(page, [
        whatHappened,
        card(page, eventPage.feed),
      ])) as [Box, Box];
      expect(Math.abs(left.x - feed.x)).toBeLessThanOrEqual(1);
      expect(left.y).toBeLessThan(feed.y);
    });
  }
});

/*
 * A way through the states that was not one step after another (#22021): a
 * state the record went past without stopping must not look as if it had
 * been in it, and an episode that OneUptime opened again keeps when it first
 * answered beside when it answered this time.
 */
test.describe("at a glance: a state skipped, a record opened again, many states", () => {
  for (const eventPage of [INCIDENT_PAGE, ALERT_PAGE]) {
    test(`${eventPage.name}: a state it went past is a hollow dot and its name, read out as skipped`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await openReady(page, eventPage, "skipped=acknowledged");

      expect(await stripStates(page)).toEqual([
        eventPage.states[0],
        // No time, nobody and nothing it is waiting for.
        { name: "Acknowledged Skipped", standing: "skipped" },
        eventPage.states[2],
      ]);
      // The word is for a screen reader: the hollow dot says it to the eye.
      const word: Box = await documentBox(
        stateStrip(page).getByText("Skipped"),
      );
      expect(word.width).toBeLessThanOrEqual(1);
      expect(word.height).toBeLessThanOrEqual(1);

      const [created, acknowledged, resolved] = await stripLooks(page);
      expect(created!.line, "the line goes on past it").toBe(LINE_WALKED);
      expect(acknowledged).toEqual({
        dot: HOLLOW,
        line: LINE_WALKED,
        weight: "400",
      });
      // Resolved, where it stands, in its own colour.
      expect(resolved).toEqual({
        dot: "rgb(16, 185, 129)",
        line: null,
        weight: "600",
      });
      await expect(hero(page)).not.toContainText("Not yet");
      await screenshotElement(hero(page), `${eventPage.name}-skipped`);
    });
  }

  test("alert-episode-overview opened again once: its first state says when, and each later one when it first came", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, ALERT_EPISODE_PAGE, "state=ongoing&reopened=once");

    expect(await stripStates(page)).toEqual([
      {
        name: "Created",
        standing: "reached",
        time: "Sep 14, 5:40 PM UTC",
        mover: "Automatically",
        notes: [`Reopened 5:52${NO_BREAK_SPACE}PM`],
      },
      {
        name: "Acknowledged",
        standing: "current",
        time: "5:55 PM",
        mover: "Alex Kim",
        notes: [`First reached ${withUnit(3, "minutes")} after it was created`],
      },
      // Resolved before, and not in this run: ahead, with when it first was.
      {
        name: "Resolved",
        standing: "upcoming",
        notes: [`First reached ${withUnit(9, "minutes")} after it was created`],
      },
    ]);
    // Everything is said of the run it is in: it is not resolved.
    expect((await stripLooks(page))[2]).toEqual({
      dot: HOLLOW,
      line: null,
      weight: "400",
    });
    await screenshotElement(hero(page), "alert-episode-reopened");
  });

  test("incident-episode-overview opened again twice: how often, and when last", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_EPISODE_PAGE, "reopened=twice");

    const [created, acknowledged, resolved] = await stripStates(page);
    expect(created).toEqual({
      name: "Created",
      standing: "reached",
      time: "Sep 14, 5:56 PM UTC",
      mover: "Automatically",
      notes: [`Reopened 2 times, last 6:01${NO_BREAK_SPACE}PM`],
    });
    expect(acknowledged?.time).toBe("6:04 PM");
    expect(resolved?.standing).toBe("current");
    expect(resolved?.time).toBe("6:14 PM");
    for (const state of [acknowledged, resolved]) {
      expect(state?.notes).toEqual([
        `First reached ${withUnit(1, "minute")} after it was declared`,
      ]);
    }
    await screenshotElement(hero(page), "incident-episode-reopened");
  });

  /*
   * A header with more states than it has room for draws them as a list:
   * never a name cut to its first letters, as seven states on a phone were
   * ("Cr...", "Ac..."), and never a word broken inside, as a long German one
   * is quick to be.
   */
  for (const eventPage of [
    INCIDENT_PAGE,
    ALERT_PAGE,
    INCIDENT_EPISODE_PAGE,
    ALERT_EPISODE_PAGE,
    SCHEDULED_MAINTENANCE_PAGE,
  ]) {
    test(`${eventPage.name}: a project's many states, and a German team's long ones, are whole at every width`, async ({
      page,
    }: {
      page: Page;
    }) => {
      for (const query of [
        "states=many&state=ongoing",
        "states=german&state=ongoing&lang=de",
      ]) {
        await open(page, eventPage.path, `${query}&sm=ongoing`);
        await expect(stateStrip(page)).toBeVisible({ timeout: 30000 });
        await expect(heroActionsGroup(page)).toBeVisible({ timeout: 30000 });
        await waitForProductionFont(page);

        for (const width of HERO_WIDTHS) {
          await page.setViewportSize({ width, height: 900 });
          await expectHeaderAtItsWidth(page, `${query} at ${width}px`);
        }
      }
    });
  }
});

test.describe("at a glance: when, and what it touched", () => {
  test("the strip opens with when it was declared, how long after the impact began, and by whom - and nothing else says it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    expect((await stripStates(page))[0]).toEqual(INCIDENT_PAGE.states[0]);
    /*
     * The date and the time each hold together. A 12-hour clock writes no
     * zero before the hour (#7652).
     */
    const times: Locator = stateStrip(page).locator("time");
    expect(await times.allTextContents()).toEqual([
      `Sep${NO_BREAK_SPACE}14, 6:01${NO_BREAK_SPACE}PM UTC`,
      // The same day in the same zone: only the time is new.
      `6:04${NO_BREAK_SPACE}PM`,
      `6:12${NO_BREAK_SPACE}PM`,
    ]);
    // Each says its day, its year and its zone all the same, on hover.
    await expect(times.nth(1)).toHaveAttribute(
      "title",
      "Sep 14, 2026, 6:04 PM UTC",
    );
    // How long it lasted stands beside the severity, once.
    await expectHeroDuration(hero(page), `Lasted ${withUnit(11, "minutes")}`);
    // And when and by whom it was declared is the strip's alone.
    const detailsLabels: Array<string> = await detailLabels(
      card(page, INCIDENT_PAGE.detailsCard),
    );
    expect(detailsLabels).not.toContain("Declared At");
    expect(detailsLabels).not.toContain("Declared By");
    expect(
      (await heroFacts(hero(page))).map((fact: LabelledValue): string => {
        return fact.label;
      }),
    ).not.toContain("Declared");
  });

  for (const eventPage of [INCIDENT_PAGE, INCIDENT_EPISODE_PAGE]) {
    for (const width of [1280, 1024, 640, 390]) {
      test(`${eventPage.name}: each time on the strip is on one line at ${width}px`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 900 });
        await openReady(page, eventPage);

        const times: Locator = stateStrip(page).locator("time");
        await expect(times).toHaveCount(3);
        for (let index: number = 0; index < 3; index++) {
          expect(
            await times.nth(index).evaluate((element: Element): number => {
              return Math.round(
                element.getBoundingClientRect().height /
                  parseFloat(getComputedStyle(element).lineHeight),
              );
            }),
            `${await times.nth(index).textContent()} is on one line`,
          ).toBe(1);
        }
        await expectNoSidewaysScroll(page, { tolerance: 1 });
      });
    }
  }

  test("Affected Resources leads the right column, with the monitor status the incident sets", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, INCIDENT_PAGE);

    const resources: Locator = card(page, "Affected Resources");
    expect(await detailLabels(resources)).toContain("Change Monitor Status to");
    await expect(resources).toContainText("Degraded");
    await expectAbove(
      resources,
      card(page, INCIDENT_PAGE.detailsCard),
      "resources before the details",
    );
    await screenshotElement(resources, "incident-affected-resources");
  });
});

test.describe("at a glance: layout", () => {
  const CASES: Array<{ eventPage: EventPage; width: number; theme: string }> = [
    { eventPage: INCIDENT_PAGE, width: 1280, theme: "light" },
    { eventPage: INCIDENT_PAGE, width: 1280, theme: "dark" },
    { eventPage: INCIDENT_PAGE, width: 1024, theme: "light" },
    { eventPage: INCIDENT_PAGE, width: 1024, theme: "dark" },
    { eventPage: INCIDENT_PAGE, width: 390, theme: "light" },
    { eventPage: INCIDENT_PAGE, width: 390, theme: "dark" },
    { eventPage: ALERT_PAGE, width: 1280, theme: "light" },
    { eventPage: ALERT_PAGE, width: 390, theme: "dark" },
    { eventPage: INCIDENT_EPISODE_PAGE, width: 1280, theme: "light" },
    { eventPage: ALERT_EPISODE_PAGE, width: 390, theme: "light" },
  ];

  for (const { eventPage, width, theme } of CASES) {
    test(`${eventPage.name} reads at a glance at ${width}px in the ${theme} theme`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await openReady(page, eventPage, theme === "dark" ? "theme=dark" : "");

      // Every name in the header is whole.
      const names: Locator = hero(page).getByTestId("event-person-name");
      const count: number = await names.count();
      expect(count, "people in the header").toBeGreaterThan(0);
      for (let index: number = 0; index < count; index++) {
        await expect(names.nth(index)).toBeVisible();
        expect(
          await isOverflowing(names.nth(index)),
          `${await names.nth(index).innerText()} is cut off`,
        ).toBe(false);
      }

      // Header, then What happened, with the rest after it.
      const whatHappened: Locator = whatHappenedCard(page);
      await expectAbove(
        hero(page),
        whatHappened,
        "the header before What happened",
      );
      const headings: Array<string> = [
        eventPage.feed,
        ...eventPage.rightColumn,
      ];
      const [top, ...cardBoxes] = await documentBoxes(page, [
        whatHappened,
        ...headings.map((heading: string): Locator => {
          return card(page, heading);
        }),
      ]);
      for (let index: number = 0; index < headings.length; index++) {
        const heading: string = headings[index]!;
        const box: Box = cardBoxes[index]!;
        expect(box.y, `${heading} is not above What happened`).toBeGreaterThan(
          top!.y - 1,
        );
      }

      /*
       * A team's avatar is a dark tile on the light card; on the dark card
       * it is lifted to slate-500, so it does not sink into the card.
       */
      const background: string = await teamAvatarBackground(ownersFact(page));
      if (theme === "dark") {
        expect(background).toContain("rgb(100, 116, 139)");
      } else {
        expect(background).not.toContain("rgb(100, 116, 139)");
      }

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await screenshotBetween(
        page,
        hero(page),
        whatHappened,
        `${eventPage.name}-at-a-glance-${width}-${theme}`,
      );
    });
  }

  /*
   * ?lang=de: the people row's labels, the strip and What happened in the
   * reader's language. The fixture loads the Dashboard's own German strings
   * (src/Locales/de.json).
   */
  for (const width of [1280, 390]) {
    test(`reads in German at ${width}px`, async ({ page }: { page: Page }) => {
      await page.setViewportSize({ width, height: 900 });
      await open(page, INCIDENT_PATH, "lang=de");

      const germanHero: Locator = hero(page);
      await expect(
        germanHero
          .getByTestId("event-commander")
          .getByTestId("event-person-name"),
      ).toHaveText(["Maya Chen"], { timeout: 30000 });
      await expect(germanHero.getByTestId("event-owners")).toBeVisible();
      await expectWhatHappenedSettled(page);

      expect((await heroFacts(germanHero)).slice(0, 2)).toEqual([
        { label: "Vorfall-Kommandant", value: "Maya Chen" },
        { label: "Eigentümer", value: "Checkout SRE, Sam Rivera" },
      ]);

      const [created, acknowledged, resolved] = await stripStates(page);
      // A name of the project's own reads as it was given.
      expect(created?.name).toBe("Created");
      expect(created?.mover).toBe("eu-west-1 probe");
      expect(created?.notes).toEqual([
        `${withUnit(3, "Minuten")} nach Beginn der Auswirkung`,
      ]);
      expect(acknowledged?.name).toBe("Bestätigt");
      expect(resolved?.name).toBe("Behoben");

      const whatHappened: Locator = card(page, "Hergang");
      await expect(whatHappened).toBeVisible();
      await expect(
        whatHappened.getByRole("region", { name: "Grundursache" }),
      ).toBeVisible();
      await expect(
        whatHappened
          .getByTestId("card-header-actions")
          .getByRole("button", { name: "Bearbeiten" }),
      ).toBeVisible();

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await screenshotBetween(
        page,
        germanHero,
        whatHappened,
        `incident-overview-at-a-glance-${width}-de`,
      );
    });
  }
});

/*
 * Issue #5293: an incident Ask AI declared on a host's page was linked to
 * nothing, and its Remediation card said only that it was "not linked to a
 * Kubernetes cluster or an infrastructure resource". The AI card's
 * Remediation step (block 43) now says, in plain words, what OneUptime AI
 * fixes and what to do: add what the incident is about under Affected
 * Resources, and OneUptime AI tries again. "Go to Affected Resources" takes the reader to that card - on a
 * phone far below - and marks where it landed. ?fixing=nothing-linked is
 * such a record with no monitor (an incident Ask AI declared);
 * ?fixing=nothing-linked-monitor names its monitor too. Both are opened
 * open (?state=created): a resolved record is not tried again, and its line
 * says so (see the last test).
 */
test.describe("the Remediation step of a record linked to nothing (issue #5293)", () => {
  const NOTHING_LINKED_INCIDENT: string =
    "This incident is not linked to a host, cluster or database, so OneUptime AI had nothing to fix.";
  const WHAT_TO_DO: string =
    "Add the host, cluster or database it is about under Affected Resources, and OneUptime AI tries again.";
  const GO_TO_AFFECTED_RESOURCES: string = "Go to Affected Resources";

  function decisionLine(page: Page): Locator {
    return remediationCard(page).getByTestId("remediation-decision-line");
  }

  test("says what OneUptime AI fixes, and what to do, with no monitor to link", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "state=created&fixing=nothing-linked",
    );

    const line: Locator = decisionLine(page);
    await expect(line).toHaveCount(1, { timeout: 30000 });
    await expect(line).toHaveAttribute("data-tone", "attention");
    await expect(line.getByTestId("remediation-decision-text")).toHaveText(
      NOTHING_LINKED_INCIDENT,
    );
    await expect(
      line.getByTestId("remediation-decision-what-to-do"),
    ).toHaveText(`What to do: ${WHAT_TO_DO}`);
    // The sentence is the why: never the engine's words.
    await expect(remediationCard(page)).not.toContainText(
      "infrastructure resource",
    );
    await expect(remediationCard(page)).toContainText("Needs attention");

    // The one step, and nothing else to follow: no monitor, no link.
    await expect(
      line.getByRole("button", { name: GO_TO_AFFECTED_RESOURCES, exact: true }),
    ).toBeVisible();
    await expect(line.getByRole("link")).toHaveCount(0);
  });

  test("with a monitor, links it too, after the step that fixes this one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "state=created&fixing=nothing-linked-monitor",
    );

    const line: Locator = decisionLine(page);
    await expect(
      line.getByTestId("remediation-decision-what-to-do"),
    ).toHaveText(
      `What to do: ${WHAT_TO_DO} Link its monitor to what it watches, and every incident it raises from then on is linked for you.`,
      { timeout: 30000 },
    );

    const go: Locator = line.getByRole("button", {
      name: GO_TO_AFFECTED_RESOURCES,
      exact: true,
    });
    const monitorLink: Locator = line.getByRole("link", {
      name: "Link Checkout API p95 latency",
    });
    await expect(monitorLink).toHaveAttribute(
      "href",
      `${DASHBOARD}/monitors/${uuid("70000000", 1)}`,
    );

    // Side by side in reading order: the button first.
    const [goBox, linkBox] = (await documentBoxes(page, [go, monitorLink])) as [
      Box,
      Box,
    ];
    expect(goBox.y <= linkBox.y).toBe(true);
    if (goBox.y === linkBox.y) {
      expect(goBox.x).toBeLessThan(linkBox.x);
    }
  });

  for (const width of [390, 1280]) {
    test(`Go to Affected Resources lands on the card, under the header, at ${width}px`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 844 });
      await openOnTab(
        page,
        INCIDENT_PATH,
        "telemetry-ai",
        "state=created&fixing=nothing-linked",
      );
      await expectWhatHappenedSettled(page);

      const go: Locator = decisionLine(page).getByRole("button", {
        name: GO_TO_AFFECTED_RESOURCES,
        exact: true,
      });
      await go.scrollIntoViewIfNeeded();
      await go.click();

      // Switches to Overview & Timeline, marks where it landed, and scrolls in view under the sticky header.
      const affectedResources: Locator = card(page, "Affected Resources");
      await expect(affectedResources).toBeVisible({ timeout: 30000 });
      await expect(affectedResources).toHaveAttribute(
        "id",
        "affected-resources",
      );
      await expect(affectedResources).toHaveAttribute(
        "data-page-anchor-landed",
        "true",
      );
      // The button's focus is handed on: Tab goes on from the card.
      await expect(affectedResources).toBeFocused();
      await expect
        .poll(
          async (): Promise<number> => {
            const box: { y: number } | null =
              await affectedResources.boundingBox();
            return box ? Math.round(box.y) : -1;
          },
          { timeout: 10000 },
        )
        .toBeGreaterThanOrEqual(0);
      const box: { y: number; height: number } | null =
        await affectedResources.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.y).toBeLessThan(844 / 2);
      await expect(
        affectedResources.getByRole("button", { name: "Edit" }),
      ).toBeInViewport();

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await screenshot(page, `remediation-linked-to-nothing-landed-${width}`, {
        fullPage: false,
      });
    });
  }

  test("an alert linked to nothing says so in its own words, and lands on its own card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openOnTab(
      page,
      ALERT_PATH,
      "telemetry-ai",
      "state=created&fixing=nothing-linked",
    );

    const line: Locator = decisionLine(page);
    await expect(line.getByTestId("remediation-decision-text")).toHaveText(
      "This alert is not linked to a host, cluster or database, so OneUptime AI had nothing to fix.",
      { timeout: 30000 },
    );

    await line
      .getByRole("button", { name: GO_TO_AFFECTED_RESOURCES, exact: true })
      .click();

    const affectedResources: Locator = card(page, "Affected Resources");
    await expect(affectedResources).toHaveAttribute(
      "data-page-anchor-landed",
      "true",
    );
    await expect(affectedResources).toBeInViewport();
  });

  test("reads the same in dark mode, at a phone's width", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "state=created&fixing=nothing-linked-monitor&theme=dark",
    );

    const line: Locator = decisionLine(page);
    await expect(line).toHaveCount(1, { timeout: 30000 });
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(
      remediationCard(page),
      "remediation-linked-to-nothing-390-dark",
    );
  });

  /*
   * Resolved, OneUptime AI does not decide about it again, whatever it is
   * linked to: the line says what happened, and - with a monitor - how the
   * next one is linked, without "tries again" or a place to go for this
   * one. A fact, not something to attend to.
   */
  test("resolved, it says what happened and how the next one is linked, never that OneUptime AI tries again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "fixing=nothing-linked-monitor",
    );

    const line: Locator = decisionLine(page);
    await expect(line).toHaveCount(1, { timeout: 30000 });
    await expect(line).toHaveAttribute("data-tone", "info");
    await expect(line.getByTestId("remediation-decision-text")).toHaveText(
      NOTHING_LINKED_INCIDENT,
    );
    await expect(
      line.getByTestId("remediation-decision-what-to-do"),
    ).toHaveText(
      "What to do: Link its monitor to what it watches, and every incident it raises from then on is linked for you.",
    );
    await expect(remediationCard(page)).not.toContainText("tries again");
    await expect(
      line.getByRole("button", { name: GO_TO_AFFECTED_RESOURCES }),
    ).toHaveCount(0);
    await expect(
      line.getByRole("link", { name: "Link Checkout API p95 latency" }),
    ).toHaveAttribute("href", `${DASHBOARD}/monitors/${uuid("70000000", 1)}`);
    await expect(
      stepPillWords(remediationCard(page), "remediation"),
    ).not.toHaveText("Needs attention");
    await expect(
      remediationCard(page).getByTestId("remediation-try-again"),
    ).toHaveCount(0);
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationCard(page),
      "remediation-linked-to-nothing-resolved",
    );
  });
});

/*
 * A cluster's Fixes off (?fixing=cluster-fixes-off): OneUptime AI only
 * investigates there. While the record is open, turning them on makes it
 * decide again (AutoRemediationRuleEngineService.onFixesTurnedOn, for the
 * 25 most recent open records), so the line says so; resolved, it says only
 * what is so.
 */
test.describe("a cluster whose Fixes are off (?fixing=cluster-fixes-off)", () => {
  const FIXES_OFF_LINE: string =
    'Fixes are off for cluster "prod-eu-west-1", so OneUptime AI only investigates there.';

  test("open, turning its Fixes on is what to do, and OneUptime AI tries again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "state=created&fixing=cluster-fixes-off",
    );

    const line: Locator = remediationCard(page).getByTestId(
      "remediation-decision-line",
    );
    await expect(line).toHaveCount(1, { timeout: 30000 });
    await expect(line.getByTestId("remediation-decision-text")).toHaveText(
      FIXES_OFF_LINE,
    );
    await expect(
      line.getByTestId("remediation-decision-what-to-do"),
    ).toHaveText(
      "What to do: Turn its Fixes on, and OneUptime AI tries again.",
    );
    await expect(
      line.getByRole("link", { name: "Open the cluster's AI agent page" }),
    ).toHaveAttribute(
      "href",
      `${DASHBOARD}/kubernetes/${uuid("85000000", 1)}/ai/agent`,
    );
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationCard(page),
      "remediation-cluster-fixes-off-open",
    );
  });

  test("resolved, the line says only that its Fixes are off", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "fixing=cluster-fixes-off",
    );

    const line: Locator = remediationCard(page).getByTestId(
      "remediation-decision-line",
    );
    await expect(line.getByTestId("remediation-decision-text")).toHaveText(
      FIXES_OFF_LINE,
      { timeout: 30000 },
    );
    await expect(
      line.getByTestId("remediation-decision-what-to-do"),
    ).toHaveCount(0);
    await expect(remediationCard(page)).not.toContainText("tries again");
    // Where its Fixes are changed stays a link: the next one may need them.
    await expect(
      line.getByRole("link", { name: "Open the cluster's AI agent page" }),
    ).toBeVisible();
  });
});

/*
 * A cluster whose Fixes are on but whose Kubernetes AI agent never
 * connected (?fixing=cluster-agent-not-connected, #5367's follow-up): the
 * agent connecting makes OneUptime AI decide again about an open record
 * (AutoRemediationRuleEngineService.onAgentConnected), so under what to do
 * - a step that ends in a helm command - the line says so, on a line of
 * its own. Resolved, it promises nothing.
 */
test("a cluster whose AI agent never connected: open, OneUptime AI tries again once it connects; resolved, nothing is promised (?fixing=cluster-agent-not-connected)", async ({
  page,
}: {
  page: Page;
}) => {
  const INSTALL_STEP: string =
    "Install the Kubernetes AI agent: helm upgrade --install kubernetes-agent oneuptime/kubernetes-agent --set aiAgent.enabled=true";

  await openOnTab(
    page,
    INCIDENT_PATH,
    "telemetry-ai",
    "state=created&fixing=cluster-agent-not-connected",
  );

  const line: Locator = remediationCard(page).getByTestId(
    "remediation-decision-line",
  );
  await expect(line).toHaveCount(1, { timeout: 30000 });
  await expect(line.getByTestId("remediation-decision-text")).toHaveText(
    'Fixes are on for cluster "staging-us-east-1", but OneUptime AI cannot apply them yet.',
  );
  const whatToDo: Locator = line.getByTestId("remediation-decision-what-to-do");
  await expect(whatToDo).toContainText(`What to do: ${INSTALL_STEP}`);
  const next: Locator = line.getByTestId(
    "remediation-decision-what-happens-next",
  );
  await expect(next).toHaveText(
    "Once its AI agent connects, OneUptime AI tries again.",
  );
  // On a line of its own, under the command: never glued to its end.
  const [step, after] = await boxesInOneFrame([
    whatToDo.locator("dd").first(),
    next,
  ]);
  expect(after!.y).toBeGreaterThanOrEqual(step!.y + step!.height - 1);
  await page.mouse.move(0, 0);
  await screenshotElement(
    remediationCard(page),
    "remediation-cluster-agent-not-connected-open",
  );

  await openOnTab(
    page,
    INCIDENT_PATH,
    "telemetry-ai",
    "fixing=cluster-agent-not-connected",
  );
  await expect(
    remediationCard(page)
      .getByTestId("remediation-decision-line")
      .getByTestId("remediation-decision-what-to-do"),
  ).toContainText(INSTALL_STEP, { timeout: 30000 });
  await expect(
    remediationCard(page).getByTestId("remediation-decision-what-happens-next"),
  ).toHaveCount(0);
  await expect(remediationCard(page)).not.toContainText("tries again");
});

/*
 * #5413's follow-up: the AI-off one line folded an open record's
 * Remediation step away, so a fixing switch turned on since had no Try
 * again. Open, with the switch on now, the card is drawn whole.
 */
test("an open incident AI did not investigate, whose fixing switch is on now, is drawn whole, with Try again (?state=created&ai=off-switch&switches=on)", async ({
  page,
}: {
  page: Page;
}) => {
  await openOnTab(
    page,
    INCIDENT_PATH,
    "telemetry-ai",
    "state=created&ai=off-switch&switches=on",
  );

  const remediation: Locator = remediationStep(page);
  await expect(remediation).toBeVisible({ timeout: 30000 });
  await expect(investigationStep(page)).toBeVisible();
  await expect(page.getByTestId("ai-off-summary")).toHaveCount(0);
  await expect(remediation.getByTestId("remediation-decision-text")).toHaveText(
    FIXING_ON_NOW_LINE,
  );
  await expectWhatHappenedSettled(page);
  await page.mouse.move(0, 0);
  await screenshotElement(
    investigationCard(page),
    "ai-card-off-switch-whole-open",
  );

  await remediation.getByRole("button", { name: "Try again" }).click();

  await expect(stepPillWords(remediation, "remediation")).toHaveText("Fixing…");
  await expect(remediation.getByTestId("remediation-try-again")).toHaveCount(0);
  expect(await apiRequestsTo(page, "/auto-remediation/try-again")).toHaveLength(
    1,
  );
});

/*
 * Issue #5293: asked to link the incident to the host it is about,
 * OneUptime AI waits for approval of add_incident_affected_resources. The
 * server prepared the action (prepareMutation), so the card says what it
 * links by name - Adds host "checkout-api-7f9c". - and leaves the list's
 * IDs out of the arguments line, where they would only repeat it.
 * ?thread=linking is that conversation, on incident #1042 and alert #311.
 */
test.describe("an action linking what a record is about waits for approval (issue #5293)", () => {
  const HOST_ID: string = uuid("84000000", 1);
  const ADDS_HOST: string = 'Adds host "checkout-api-7f9c".';

  function approvalPrompt(page: Page): Locator {
    return answers(page).first().getByRole("group", {
      name: "Actions waiting for approval",
    });
  }

  test("the card names the host it links, and running it links it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConversation(page, "thread=linking");
    const answer: Locator = answers(page).first();
    const prompt: Locator = approvalPrompt(page);

    await expect(prompt).toContainText("The AI wants to perform 1 action");
    // Named by its number: never by the ID the arguments carry.
    await expect(prompt).toContainText(
      "Link incident #1042 to affected resources",
    );
    await expect(prompt.getByTestId("tool-approval-description")).toHaveText(
      ADDS_HOST,
    );
    /*
     * The title names the incident by its number, and the line names the
     * host: neither's ID is repeated in the arguments.
     */
    await expect(prompt).not.toContainText("incidentId");
    await expect(prompt).not.toContainText(INCIDENT_ID);
    await expect(prompt).not.toContainText("affectedResources");
    await expect(prompt).not.toContainText(HOST_ID);

    await prompt.getByRole("button", { name: /Run 1 action/ }).click();

    const decisions: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/ai-investigation/conversation/respond-to-approval",
    );
    expect(decisions).toHaveLength(1);
    expect(decisions[0]!.body["decisions"]).toEqual([
      { toolCallId: "call_link", approved: true },
    ]);

    await expect(answer).toContainText(
      "Done — incident #1042 is linked to host checkout-api-7f9c.",
    );
    await expect(prompt).toHaveCount(0);
    await expect(
      answer.getByRole("list", { name: "Actions" }).getByRole("listitem"),
    ).toHaveText(["Link incident #1042 to affected resources · Done"]);
  });

  test("an alert's card names the host the same way", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConversation(page, "thread=linking", ALERT_PATH);
    const prompt: Locator = approvalPrompt(page);

    await expect(prompt).toContainText("Link alert #311 to affected resources");
    await expect(prompt.getByTestId("tool-approval-description")).toHaveText(
      ADDS_HOST,
    );
    await expect(prompt).not.toContainText(ALERT_ID);
    await expect(prompt).not.toContainText(HOST_ID);
  });

  for (const theme of ["light", "dark"]) {
    test(`on a phone the line stays inside the card (${theme})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await openConversation(
        page,
        `thread=linking${theme === "dark" ? "&theme=dark" : ""}`,
      );
      const prompt: Locator = approvalPrompt(page);
      const description: Locator = prompt.getByTestId(
        "tool-approval-description",
      );

      await expect(description).toBeVisible();
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      // The line wraps inside the card rather than running past it.
      const [promptBox, descriptionBox] = await boxesInOneFrame([
        prompt,
        description,
      ]);
      expect(promptBox).not.toBeNull();
      expect(descriptionBox).not.toBeNull();
      expect(descriptionBox!.x).toBeGreaterThanOrEqual(promptBox!.x);
      expect(descriptionBox!.x + descriptionBox!.width).toBeLessThanOrEqual(
        promptBox!.x + promptBox!.width + 0.5,
      );

      /*
       * The title in full - the incident it acts on included - wrapped
       * rather than cut at one line.
       */
      const title: Locator = prompt.getByTestId("tool-approval-title");
      await expect(title).toHaveText(
        "Link incident #1042 to affected resources",
      );
      expect(
        await title.evaluate((element: HTMLElement): boolean => {
          return (
            element.scrollHeight <= element.clientHeight + 1 &&
            element.scrollWidth <= element.clientWidth + 1
          );
        }),
      ).toBe(true);

      /*
       * Allow and Skip under the action, which keeps the card's whole
       * width (#5301's UI review): beside it on a phone, German's wider
       * buttons left the title 85 px and cut it at three lines.
       */
      const action: Locator = prompt.getByTestId("tool-approval-action");
      const choice: Locator = prompt.getByTestId("tool-approval-choice");
      await expect(choice).toBeVisible();
      const [actionBox, titleBox, choiceBox] = await boxesInOneFrame([
        action,
        title,
        choice,
      ]);
      expect(choiceBox!.y).toBeGreaterThanOrEqual(
        titleBox!.y + titleBox!.height,
      );
      // The text's width is the action's, less its padding and border.
      expect(titleBox!.width).toBeGreaterThanOrEqual(actionBox!.width - 28);
      // The pair starts where the text starts.
      expect(Math.abs(choiceBox!.x - titleBox!.x)).toBeLessThanOrEqual(1);

      await screenshotElement(prompt, `tool-approval-linking-390-${theme}`);
    });
  }

  test("on a wide card Allow and Skip sit beside the action, at its end", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConversation(page, "thread=linking");
    const prompt: Locator = approvalPrompt(page);
    const title: Locator = prompt.getByTestId("tool-approval-title");
    const choice: Locator = prompt.getByTestId("tool-approval-choice");

    await expect(choice).toBeVisible();
    // Named after the action it decides, for a screen reader.
    await expect(
      prompt.getByRole("group", {
        name: "Link incident #1042 to affected resources",
      }),
    ).toBeVisible();

    const [titleBox, choiceBox] = await boxesInOneFrame([title, choice]);
    // On the title's line, past its end.
    expect(Math.abs(choiceBox!.y - titleBox!.y)).toBeLessThan(8);
    expect(choiceBox!.x).toBeGreaterThan(titleBox!.x + titleBox!.width);
  });

  /*
   * The server stores the card's title and line as sentences beside their
   * English, and the incident's conversation says them in the reader's
   * language: German, and Persian read right to left - the incident's
   * number and the host's name as written, set apart in a Persian
   * sentence. Its words are read from the locale file the page draws.
   */
  for (const language of ["de", "fa"]) {
    test(`the card says it in the reader's language (?lang=${language})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const words: Record<string, string> = JSON.parse(
        await fs.readFile(
          path.resolve(
            __dirname,
            "../../App/FeatureSet/Dashboard/src/Locales",
            `${language}.json`,
          ),
          "utf8",
        ),
      ) as Record<string, string>;
      const sentence: (
        key: string,
        values: Record<string, string>,
      ) => string = (key: string, values: Record<string, string>): string => {
        let text: string = words[key]!;
        for (const name of Object.keys(values)) {
          text = text.split(`{{${name}}}`).join(values[name]!);
        }
        return text;
      };

      await openOnTab(
        page,
        INCIDENT_PATH,
        "telemetry-ai",
        `thread=linking&lang=${language}${language === "fa" ? "&dir=auto" : ""}`,
      );
      const title: Locator = conversation(page).getByTestId(
        "tool-approval-title",
      );
      const line: Locator = conversation(page).getByTestId(
        "tool-approval-description",
      );
      await expect(title).toBeVisible({ timeout: 30000 });

      const said: { title: string; line: string; direction: string } =
        await conversation(page).evaluate(
          (
            element: Element,
          ): { title: string; line: string; direction: string } => {
            const read: (testId: string) => Element = (
              testId: string,
            ): Element => {
              return element.querySelector(`[data-testid="${testId}"]`)!;
            };
            const marks: RegExp = /[\u2066-\u2069]/g;
            return {
              title: (read("tool-approval-title").textContent || "").replace(
                marks,
                "",
              ),
              line: (
                read("tool-approval-description").textContent || ""
              ).replace(marks, ""),
              direction: window.getComputedStyle(
                read("tool-approval-title").querySelector("bdi")!,
              ).direction,
            };
          },
        );

      expect(said.title).toBe(
        sentence("Link incident {{incident}} to affected resources", {
          incident: "#1042",
        }),
      );
      expect(said.line).toBe(
        sentence("Adds {{resources}}.", {
          resources: `${words["host"]} "checkout-api-7f9c"`,
        }),
      );
      expect(said.direction).toBe(language === "fa" ? "rtl" : "ltr");
      /*
       * The question someone asked in English reads its own way on either
       * page: left to right, its full stop at its end.
       */
      await expect(
        conversation(page)
          .getByTestId("investigation-conversation-question-text")
          .first(),
      ).toHaveCSS("direction", "ltr");
      await expect(line).toBeVisible();
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await screenshotElement(
        conversation(page),
        `tool-approval-linking-${language}`,
      );
    });
  }
});

/*
 * An investigation that could not tell the cause for lack of logs says so,
 * under its report, with the way forward (?stall=; the follow-up of #5242
 * that #5273 listed). The fixture records the stall as the engine does, an
 * InvestigationStalled event before RunCompleted, beside an inconclusive
 * report.
 */
test.describe("an investigation the logs could not help (?stall=)", () => {
  const STALL_NOTICE: string = "investigation-log-stall";
  const SET_UP_LOGS: string = "investigation-log-stall-set-up-logs";
  const LOGS_AI: string = "investigation-log-stall-logs-ai";

  async function openStall(
    page: Page,
    pagePath: string,
    query: string,
  ): Promise<Locator> {
    await openOnTab(page, pagePath, "telemetry-ai", query);

    const notice: Locator = investigationCard(page).getByTestId(STALL_NOTICE);
    await expect(notice).toBeVisible({ timeout: 30000 });
    return notice;
  }

  async function shoot(page: Page, name: string): Promise<void> {
    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await investigationCard(page).screenshot({
      path: path.join(SCREENSHOTS, `log-stall-${name}.png`),
    });
  }

  test("no log reached OneUptime: No logs to read, under the report, and where to set them up", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openStall(
      page,
      INCIDENT_PATH,
      "stall=nologs",
    );

    await expect(notice).toContainText("No logs to read");
    await expect(notice).toContainText(
      "No logs reached OneUptime from the hour before this incident started, so OneUptime AI had none to read. Send your services' logs to OneUptime, and the next investigation can use them.",
    );
    await expect(notice.getByTestId(SET_UP_LOGS)).toHaveText("Set up logs");
    await expect(notice.getByTestId(SET_UP_LOGS)).toHaveAttribute(
      "href",
      `${DASHBOARD}/logs/documentation`,
    );
    await expect(notice.getByTestId(LOGS_AI)).toHaveCount(0);

    /*
     * Something to act on: said under the folded report's summary too
     * (block 43), and under the whole report once it is open.
     */
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "false");
    await expectAbove(
      foldedReportSummary(page),
      notice,
      "the summary, then the notice",
    );
    await showFullReport(page);
    await expect(notice).toBeVisible();

    // Under the report it explains, before its working.
    const order: Array<string> = await investigationCard(page).evaluate(
      (card: Element): Array<string> => {
        const notice: Element | null = card.querySelector(
          "[data-testid='investigation-log-stall']",
        );
        const report: Element | null = card.querySelector(
          "[data-testid='investigation-report-open'] h3",
        );
        const details: Element | null = Array.from(
          card.querySelectorAll("h3"),
        ).find((heading: Element): boolean => {
          return heading.textContent === "Evidence and activity";
        }) as Element | null;
        const before: (a: Element | null, b: Element | null) => boolean = (
          a: Element | null,
          b: Element | null,
        ): boolean => {
          return Boolean(
            a &&
              b &&
              a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING,
          );
        };
        return [
          before(report, notice) ? "report before notice" : "notice first",
          before(notice, details) ? "notice before details" : "details first",
        ];
      },
    );
    expect(order).toEqual(["report before notice", "notice before details"]);

    await shoot(page, "nologs-1280");
  });

  test("logs reached OneUptime and none matched: how often it searched, and both ways forward", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openStall(
      page,
      INCIDENT_PATH,
      "stall=nomatch",
    );

    await expect(notice).toContainText("No logs about this incident");
    await expect(notice).toContainText(
      "OneUptime AI searched the logs 3 times and found nothing about this incident.",
    );
    await expect(notice.getByTestId(SET_UP_LOGS)).toHaveAttribute(
      "href",
      `${DASHBOARD}/logs/documentation`,
    );
    await expect(notice.getByTestId(LOGS_AI)).toHaveText(
      "Find unlogged failures",
    );
    await expect(notice.getByTestId(LOGS_AI)).toHaveAttribute(
      "href",
      `${DASHBOARD}/logs/ai/insights`,
    );

    // The report itself says it could not tell, and offers no fix.
    await showFullReport(page);
    await expect(investigationCard(page)).toContainText("Could not determine");
    await expect(
      investigationCard(page).getByRole("button", { name: OPEN_FIX_PR }),
    ).toHaveCount(0);

    await shoot(page, "nomatch-1280");
  });

  test("an alert's card says it of the alert", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openStall(page, ALERT_PATH, "stall=nomatch");

    await expect(notice).toContainText("No logs about this alert");
    await expect(notice).toContainText("found nothing about this alert");
  });

  test("an investigation that found the cause says nothing of the kind", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai");
    await expect(investigationCard(page)).toContainText(INCIDENT_TLDR, {
      timeout: 30000,
    });
    await expect(investigationCard(page).getByTestId(STALL_NOTICE)).toHaveCount(
      0,
    );
  });

  test("on a phone the line and its links fit the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const notice: Locator = await openStall(
      page,
      INCIDENT_PATH,
      "stall=nomatch",
    );
    await notice.scrollIntoViewIfNeeded();

    const fit: { cardBox: number; links: Array<number> } = await page.evaluate(
      (): { cardBox: number; links: Array<number> } => {
        const card: Element | null =
          document.querySelector("#ai-investigation");
        const right: number = card ? card.getBoundingClientRect().right : 0;
        return {
          cardBox: right,
          links: Array.from(
            document.querySelectorAll(
              "[data-testid='investigation-log-stall-actions'] a",
            ),
          ).map((link: Element): number => {
            return link.getBoundingClientRect().right;
          }),
        };
      },
    );

    await expectNoSidewaysScroll(page);
    expect(fit.links).toHaveLength(2);
    for (const linkRight of fit.links) {
      expect(linkRight).toBeLessThanOrEqual(fit.cardBox + 1);
    }

    await shoot(page, "nomatch-390");
  });

  test("in the dark theme the line reads light on the card, its links indigo", async ({
    page,
  }: {
    page: Page;
  }) => {
    const notice: Locator = await openStall(
      page,
      INCIDENT_PATH,
      "stall=nomatch&theme=dark",
    );

    const looks: { title: string; text: string; link: string } =
      await notice.evaluate(
        (element: Element): { title: string; text: string; link: string } => {
          const paragraphs: Array<Element> = Array.from(
            element.querySelectorAll("p"),
          );
          const link: Element | null = element.querySelector("a");
          return {
            title: window.getComputedStyle(paragraphs[0]!).color,
            text: window.getComputedStyle(paragraphs[1]!).color,
            link: link ? window.getComputedStyle(link).color : "",
          };
        },
      );

    // Not the light theme's near-black and gray on a dark card.
    expect(looks.title).not.toBe("rgb(17, 24, 39)");
    expect(looks.text).not.toBe("rgb(75, 85, 99)");
    expect(looks.link).not.toBe("");

    await shoot(page, "nomatch-dark");
  });
});

/*
 * A fix that changes a cloud account is dry-run before anyone approves it
 * (CloudChangeDryRun): under the change, the AI card's Remediation step
 * says what the dry run found - it would run (the call it would make and
 * its undo), the agent would refuse it (why, in amber), it could not
 * finish, or it is being checked - and each says nothing was changed. Dry
 * run again checks once more, and the answer lands on the step's next
 * poll. ?cloudfix= is such a fix on Incident #1042, for the AWS account
 * "prod".
 */
test.describe("a cloud fix's dry run on the Remediation step", () => {
  const SERVICE: string =
    "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api";
  const COMMAND: string = `cloud scale-out ${SERVICE} --count 8`;
  const UNDO: string = `To undo it: cloud scale-in ${SERVICE} --count 4`;
  const CLOUD_FIX_SUGGESTION_ID: string = uuid("93000000", 1);
  const WOULD_RUN: RegExp =
    /^Dry run .+: this change would run\. Nothing was changed\.$/;

  function dryRunNote(page: Page): Locator {
    return remediationCard(page).getByTestId("remediation-dry-run");
  }

  function dryRunButton(page: Page): Locator {
    return remediationCard(page).getByTestId("remediation-dry-run-button");
  }

  // The plan's row of the change, which holds its dry run.
  function changeRow(page: Page): Locator {
    return remediationCard(page)
      .locator("li")
      .filter({ hasText: COMMAND })
      .last();
  }

  async function openCloudFix(page: Page, query: string): Promise<void> {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
    await openEveryFix(page);
    await expect(
      remediationCard(page).getByText(COMMAND, { exact: true }),
    ).toBeVisible({ timeout: 30000 });
  }

  test("would run: nothing was changed, then the call it would make and its undo, beside Approve & Run", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=would-run");

    const note: Locator = dryRunNote(page);
    await expect(note).toHaveAttribute("data-status", "WouldRun");
    await expect(note.getByTestId("remediation-dry-run-headline")).toHaveText(
      WOULD_RUN,
    );
    const summary: Locator = note.getByTestId("remediation-dry-run-summary");
    await expect(summary).toContainText(
      "It would make ecs:UpdateService with desiredCount, and nothing else.",
    );
    await expect(summary).toContainText(UNDO);
    // Under the change it checked.
    await expect(
      changeRow(page).getByTestId("remediation-dry-run"),
    ).toHaveCount(1);

    await expect(
      remediationCard(page).getByTestId("remediation-approve-button"),
    ).toBeVisible();
    await expect(dryRunButton(page)).toHaveText("Dry run again");
    await expect(dryRunButton(page)).toBeEnabled();

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(
      remediationCard(page),
      "remediation-cloud-dry-run-would-run",
    );
  });

  test("would be refused: amber, with the agent's reason, and Approve & Run stays: the agent checks the change again when it runs", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=refused");

    const note: Locator = dryRunNote(page);
    await expect(note).toHaveAttribute("data-status", "WouldBeRefused");
    await expect(note.getByTestId("remediation-dry-run-headline")).toHaveText(
      /^Dry run .+: the agent would refuse this change\. Nothing was changed\.$/,
    );
    await expect(note.getByTestId("remediation-dry-run-summary")).toContainText(
      "(ONEUPTIME_AI_CLOUD_REQUIRED_TAG)",
    );
    // Amber words and mark, on the AI card itself: no box (block 43).
    await expect(note).toHaveClass(/text-amber-800/);
    expect(await frameLook(note)).toEqual(NO_FRAME);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await expect(
      remediationCard(page).getByTestId("remediation-approve-button"),
    ).toBeVisible();
    await screenshotElement(
      remediationCard(page),
      "remediation-cloud-dry-run-refused",
    );
  });

  test("could not finish: says so, with what the server knows, and nothing was changed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=failed");

    const note: Locator = dryRunNote(page);
    await expect(note).toHaveAttribute("data-status", "Failed");
    await expect(note.getByTestId("remediation-dry-run-headline")).toHaveText(
      /^Dry run .+: it could not finish\. Nothing was changed\.$/,
    );
    await expect(note.getByTestId("remediation-dry-run-summary")).toContainText(
      "did not pick up the command in time",
    );
    await expect(note).not.toHaveClass(/amber/);
  });

  test("being checked: one status line, and Dry run again waits for the answer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=running");

    const note: Locator = dryRunNote(page);
    await expect(note).toHaveAttribute("data-status", "Running");
    await expect(note).toHaveAttribute("role", "status");
    await expect(note).toHaveText("Checking this change with a dry run…");
    await expect(dryRunButton(page)).toBeDisabled();
    await screenshotElement(
      remediationCard(page),
      "remediation-cloud-dry-run-running",
    );
  });

  test("no dry run yet, as from before dry runs: Dry run, and no answer under the change", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=none");

    await expect(dryRunNote(page)).toHaveCount(0);
    await expect(dryRunButton(page)).toHaveText("Dry run");
    await expect(dryRunButton(page)).toBeEnabled();
  });

  test("Dry run again checks once more: the change is being checked at once, and its answer lands on the next poll", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=failed");
    await expect(dryRunNote(page)).toHaveAttribute("data-status", "Failed");

    await dryRunButton(page).click();

    // Read again right after the click: on its way, so the card polls.
    await expect(dryRunNote(page)).toHaveAttribute("data-status", "Running");
    await expect(dryRunButton(page)).toBeDisabled();

    const posts: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/auto-remediation/dry-run",
    );
    expect(posts).toHaveLength(1);
    expect(posts[0]!.method).toBe("POST");
    expect(posts[0]!.body).toEqual({ suggestionId: CLOUD_FIX_SUGGESTION_ID });

    // The card's next poll (every 15 s) reads the answer.
    await expect(dryRunNote(page)).toHaveAttribute("data-status", "WouldRun", {
      timeout: 30000,
    });
    await expect(
      dryRunNote(page).getByTestId("remediation-dry-run-headline"),
    ).toHaveText(WOULD_RUN);
    await expect(dryRunButton(page)).toBeEnabled();
    // One click, one dry run.
    expect(await apiRequestsTo(page, "/auto-remediation/dry-run")).toHaveLength(
      1,
    );
  });

  test("a click the server refuses says the dry run did not start and nothing was changed, with why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCloudFix(page, "cloudfix=failed&fail=dry-run");

    await dryRunButton(page).click();

    const refusal: Locator = remediationCard(page).getByTestId(
      "remediation-action-error",
    );
    await expect(refusal).toContainText(
      "Could not start the dry run: nothing was changed",
    );
    await expect(refusal).toContainText(
      "The Cloud AI agent of this AWS account is offline, so the change cannot be dry-run.",
    );
    // The answer it had stays.
    await expect(dryRunNote(page)).toHaveAttribute("data-status", "Failed");
    await expect(dryRunButton(page)).toBeEnabled();
  });

  test("reads at a phone's width in dark mode: the long resource id stays inside the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openCloudFix(page, "cloudfix=refused&theme=dark");

    const note: Locator = dryRunNote(page);
    await expect(note).toHaveAttribute("data-status", "WouldBeRefused");
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    const [cardBox, noteBox] = (await documentBoxes(page, [
      remediationCard(page),
      note,
    ])) as [Box, Box];
    expect(noteBox.x).toBeGreaterThanOrEqual(cardBox.x);
    expect(noteBox.x + noteBox.width).toBeLessThanOrEqual(
      cardBox.x + cardBox.width + 1,
    );
    expect(
      await isOverflowing(note.getByTestId("remediation-dry-run-summary")),
    ).toBe(false);

    await screenshotElement(
      remediationCard(page),
      "remediation-cloud-dry-run-refused-390-dark",
    );
  });
});

/*
 * What a person approving a fix weighs, under each change (block 42): a
 * cloud change says what it does in plain words above its exact command,
 * read from the command itself - "Scale the ECS service checkout-api out to
 * 8 tasks" - and a change that waits says how the same change went the last
 * times OneUptime AI made it there (RemediationTrackRecordLine): its words
 * after a dot, red when it never worked, and each incident it ran for, a
 * link to its page. ?cloudfix= is a fix on Incident #1042 for the AWS
 * account "prod"; ?trackrecord= its record on the account. Kept to a few
 * page loads: Event Overview's halves are near their groups' time.
 */
test.describe("a fix's changes in plain words, and how each went before", () => {
  const SERVICE: string =
    "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api";
  const COMMAND: string = `cloud scale-out ${SERVICE} --count 8`;
  const WORDS: string = "Scale the ECS service checkout-api out to 8 tasks";

  // The plan's row of the change.
  function changeRow(page: Page): Locator {
    return remediationCard(page)
      .locator("li")
      .filter({ hasText: COMMAND })
      .last();
  }

  function trackRecord(page: Page): Locator {
    return changeRow(page).getByTestId("remediation-command-track-record");
  }

  function trackRecordText(page: Page): Locator {
    return changeRow(page).getByTestId("remediation-command-track-record-text");
  }

  async function openChange(page: Page, query: string): Promise<void> {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
    await openEveryFix(page);
    await expect(
      remediationCard(page).getByText(COMMAND, { exact: true }),
    ).toBeVisible({ timeout: 30000 });
  }

  // The words above the command, the record under it, and its runs' links.
  async function expectWordsAndRecord(page: Page): Promise<void> {
    const row: Locator = changeRow(page);
    const words: Locator = row.getByTestId("remediation-command-words");

    await expect(words).toHaveText(WORDS);
    await expect(trackRecord(page)).toHaveAttribute("data-tone", "Worked");
    await expect(trackRecordText(page)).toHaveText(
      "Worked all 3 times it ran here before",
    );

    const [wordsBox, commandBox, recordBox]: Array<Box> = await documentBoxes(
      page,
      [words, row.getByText(COMMAND, { exact: true }), trackRecord(page)],
    );
    expect(wordsBox!.y).toBeLessThan(commandBox!.y);
    expect(commandBox!.y).toBeLessThan(recordBox!.y);

    const runs: Locator = trackRecord(page).getByTestId(
      "remediation-track-record-run",
    );
    await expect(runs).toHaveText(["#1036", "#1029", "#1017"]);
    await expect(runs.first()).toHaveAttribute("href", incidentPath(1036));
    // The link says how its run went.
    await expect(runs.first()).toHaveAttribute("title", "Worked here");

    /*
     * The runs move as one group: on a narrow card they sit together under
     * the sentence, never one left behind at the end of its line.
     */
    const runBoxes: Array<Box> = await documentBoxes(page, [
      runs.nth(0),
      runs.nth(1),
      runs.nth(2),
    ]);
    expect(runBoxes[1]!.y).toBe(runBoxes[0]!.y);
    expect(runBoxes[2]!.y).toBe(runBoxes[0]!.y);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    expect(await isOverflowing(words)).toBe(false);
  }

  test("at 1280px: the words above the command, the record under it, and a run's link opens the incident it fixed (?trackrecord=worked)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openChange(page, "cloudfix=would-run&trackrecord=worked");

    await expectWordsAndRecord(page);
    await screenshotElement(
      remediationCard(page),
      "remediation-track-record-worked-1280",
    );

    await trackRecord(page)
      .getByTestId("remediation-track-record-run")
      .filter({ hasText: "#1029" })
      .click();
    await expect(page).toHaveURL(new RegExp(`${incidentPath(1029)}$`));
  });

  test("at a 390px phone, dark: the same, inside the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openChange(page, "cloudfix=would-run&trackrecord=worked&theme=dark");

    await expectWordsAndRecord(page);
    await screenshotElement(
      remediationCard(page),
      "remediation-track-record-worked-390-dark",
    );
  });

  test("never worked here: red; worked some times: an amber dot and the failed run in red; no record: no line, the words still", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openChange(page, "cloudfix=would-run&trackrecord=failed");
    await expect(trackRecord(page)).toHaveAttribute("data-tone", "DidNotWork");
    // Two runs: "either", never "the 2 times".
    await expect(trackRecordText(page)).toHaveText(
      "Didn't work either time it ran here before",
    );
    await expect(trackRecordText(page).locator("..")).toHaveClass(
      /text-rose-700/,
    );
    await expect(
      trackRecord(page).getByTestId("remediation-track-record-run").first(),
    ).toHaveAttribute("title", "Didn't work here");
    await screenshotElement(changeRow(page), "remediation-track-record-failed");

    await openChange(page, "cloudfix=would-run&trackrecord=mixed");
    await expect(trackRecord(page)).toHaveAttribute("data-tone", "Mixed");
    await expect(trackRecordText(page)).toHaveText(
      "Worked 2 of the 3 times it ran here before",
    );
    await expect(trackRecord(page).locator(".bg-amber-500")).toHaveCount(1);
    // The one run that did not work is the red link, and says so.
    const mixedRuns: Locator = trackRecord(page).getByTestId(
      "remediation-track-record-run",
    );
    await expect(mixedRuns.nth(1)).toHaveText("#1029");
    await expect(mixedRuns.nth(1)).toHaveClass(/text-rose-700/);
    await expect(mixedRuns.nth(1)).toHaveAttribute("title", "Didn't work here");
    await expect(mixedRuns.nth(0)).toHaveClass(/text-indigo-600/);

    await openChange(page, "cloudfix=would-run");
    await expect(
      changeRow(page).getByTestId("remediation-command-words"),
    ).toHaveText(WORDS);
    await expect(trackRecord(page)).toHaveCount(0);
  });

  test("reads in German: the kind translated with the sentence, the record in German (?lang=de)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openChange(page, "cloudfix=would-run&trackrecord=worked&lang=de");

    await expect(
      changeRow(page).getByTestId("remediation-command-words"),
    ).toHaveText("ECS-Dienst checkout-api: auf 8 Tasks hochskalieren");
    await expect(trackRecordText(page)).toHaveText(
      "Hat bei allen 3 früheren Ausführungen hier geholfen",
    );
    await screenshotElement(
      changeRow(page),
      "remediation-track-record-worked-de",
    );
  });

  test("reads in Persian, right to left, at 390px (?lang=fa&dir=auto)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openChange(
      page,
      "cloudfix=would-run&trackrecord=worked&lang=fa&dir=auto",
    );

    const words: Locator = changeRow(page).getByTestId(
      "remediation-command-words",
    );
    await expect(words).toHaveText(
      "سرویس ECS checkout-api را به ۸ تسک افزایش دهید",
    );
    // The line reads the language's way, whatever word it starts with.
    expect(
      await words.evaluate((element: Element): string => {
        return getComputedStyle(element).direction;
      }),
    ).toBe("rtl");
    await expect(trackRecordText(page)).toHaveText(
      "در همهٔ ۳ باری که پیش‌تر اینجا اجرا شد مؤثر بود",
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(
      remediationCard(page),
      "remediation-track-record-worked-390-fa",
    );
  });
});

/*
 * What the investigation ruled out (block 42): a responder trusts a cause
 * they can see was weighed against the others. The report's Ruled out
 * section is drawn as the list it is - one cause a line, a cross before it,
 * the cause and then why, citations and all - between the evidence and the
 * next steps. ?ruledout=on is such a report on Incident #1042.
 */
test.describe("what the investigation ruled out", () => {
  /*
   * The report is the region its page's language names: "Investigation
   * report" in English, the locale's words on a Persian page (the region is
   * translated, so the English name found nothing there).
   */
  async function openRuledOut(
    page: Page,
    query: string,
    reportName?: string,
  ): Promise<Locator> {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
    await showFullReport(page);

    const report: Locator = reportName
      ? page.getByRole("region", { name: reportName, exact: true })
      : reportSection(page);
    const list: Locator = report.getByTestId("investigation-ruled-out");
    await expect(list).toBeVisible({ timeout: 30000 });
    return list;
  }

  test("at 1280px: one cause a line, the cause first, cited, between the evidence and the next steps", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const list: Locator = await openRuledOut(page, "ruledout=on");

    const causes: Locator = list.getByTestId("investigation-ruled-out-cause");
    await expect(causes).toHaveCount(3);
    await expect(
      causes.getByTestId("investigation-ruled-out-cause-name"),
    ).toHaveText([
      "The orders database itself",
      "A traffic spike",
      "The cloud underneath",
    ]);
    const firstReason: Locator = causes
      .first()
      .getByTestId("investigation-ruled-out-cause-reason");
    // On a line of its own, why starts with a capital.
    await expect(firstReason).toContainText("Its CPU stayed under 30%");
    await expect(
      firstReason.getByRole("button", { name: /^Citation C6:/ }),
    ).toBeVisible();

    const headings: Array<string> = await reportSection(page)
      .getByRole("heading", { level: 3 })
      .allTextContents();
    expect(headings.indexOf("Ruled out")).toBeGreaterThan(
      headings.indexOf("Evidence"),
    );
    expect(headings.indexOf("Suggested next steps")).toBeGreaterThan(
      headings.indexOf("Ruled out"),
    );

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(list, "investigation-ruled-out-1280");
  });

  test("at a 390px phone, dark: the list stays inside the report", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const list: Locator = await openRuledOut(page, "ruledout=on&theme=dark");

    await expect(list.getByTestId("investigation-ruled-out-cause")).toHaveCount(
      3,
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(list, "investigation-ruled-out-390-dark");
  });

  test("on a Persian page, an English cause keeps its cross at its left, beside its first word (?lang=fa&dir=auto)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const persian: Record<string, string> = JSON.parse(
      await fs.readFile(
        path.resolve(
          __dirname,
          "../../App/FeatureSet/Dashboard/src/Locales",
          "fa.json",
        ),
        "utf8",
      ),
    ) as Record<string, string>;
    const list: Locator = await openRuledOut(
      page,
      "ruledout=on&lang=fa&dir=auto",
      persian["Investigation report"],
    );

    const cause: Locator = list
      .getByTestId("investigation-ruled-out-cause")
      .first();
    await expect(cause).toHaveAttribute("dir", "ltr");

    const [crossBox, nameBox]: Array<Box> = await documentBoxes(page, [
      cause.locator("svg"),
      cause.getByTestId("investigation-ruled-out-cause-name"),
    ]);
    expect(crossBox!.x).toBeLessThan(nameBox!.x);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(list, "investigation-ruled-out-390-fa");
  });
});

/*
 * ---------------------------------------------------------------------------
 * The AI card in two steps (block 43): "Can you make it in two steps?
 * Investigation would be one step, and remediation would be the other
 * step ... When remediation is enabled, it should show. Up there, it
 * should show the remediation card. If no remediation is happening because
 * of some error, show why remediation doesn't happen."
 *
 * The OneUptime AI card holds both, up top: 1 Investigation, folded to its
 * summary once it reports, and 2 Remediation, which was a card of its own
 * far down the page - each with a status pill beside its title, and a mark
 * on a rail that joins them.
 * ---------------------------------------------------------------------------
 */

const NOT_TRIED: string = "OneUptime AI has not tried to fix this incident.";
const WAITING_FOR_INVESTIGATION: string =
  "OneUptime AI decides how to fix this incident once the investigation is done, so it can act on the root cause.";
const FIXING_OFF_LINE: string =
  '"Fix new incidents automatically" is off for this project, so OneUptime AI did not try to fix this incident.';
const FIXING_ON_NOW_LINE: string =
  '"Fix new incidents automatically" was off when OneUptime AI checked this incident. It is on now.';
const TRY_AGAIN_HINT: string =
  "Checks this incident again with the project's settings as they are now.";
const TOO_SOON: string =
  "OneUptime AI has just checked this incident. Try again in a moment.";

// Opens a record and waits for its AI card to have drawn both steps.
async function openTwoSteps(
  page: Page,
  query: string,
  remediationPill: string,
  pagePath: string = INCIDENT_PATH,
): Promise<{ investigation: Locator; remediation: Locator }> {
  await openOnTab(page, pagePath, "telemetry-ai", query);
  const investigation: Locator = investigationStep(page);
  const remediation: Locator = remediationStep(page);
  await expect(remediation).toBeVisible({ timeout: 30000 });
  await expect(stepPillWords(remediation, "remediation")).toHaveText(
    remediationPill,
    { timeout: 30000 },
  );
  await expectWhatHappenedSettled(page);
  return { investigation, remediation };
}

test.describe("the AI card in two steps: Investigation, then Remediation (block 43)", () => {
  test("up top, one card holds both: the investigation folded to its summary, then what fixing did", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { investigation, remediation } = await openTwoSteps(
      page,
      "",
      "Not tried",
    );

    const aiCard: Locator = investigationCard(page);
    await expect(aiCard).toHaveCount(1);
    await expect(aiCard.getByTestId("card-description")).toHaveText(
      "What OneUptime AI found, and what it is doing about it.",
    );
    await expect(aiCard.getByTestId("ai-card-step-investigation")).toHaveCount(
      1,
    );
    await expect(aiCard.getByTestId("ai-card-step-remediation")).toHaveCount(1);

    // Step 1: its title and pill on one line, its mark a check: it reported.
    await expect(stepTitle(page, STEP_TITLES_AND_PILLS[0]!)).toBeVisible();
    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Completed",
    );
    await expect(investigation).toHaveAttribute("data-indicator", "done");
    await expect(investigation).toHaveAttribute("data-step", "1");
    await expect(
      page.getByTestId("ai-card-step-investigation-rail"),
    ).toBeVisible();

    // Folded to its answer, with the rest one press away.
    await expect(foldedReportSummary(page)).toHaveText(INCIDENT_TLDR);
    await expect(reportToggle(page)).toHaveText(SHOW_FULL_REPORT);
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "false");
    await expect(reportSection(page)).toHaveCount(0);
    await expect(page.getByText(VERDICT_QUESTION)).toHaveCount(0);

    // Step 2, under it: nothing was decided for this incident yet.
    await expect(stepTitle(page, STEP_TITLES_AND_PILLS[1]!)).toBeVisible();
    await expect(remediation).toHaveAttribute("data-step", "2");
    await expect(
      remediation.getByTestId("remediation-step-not-tried"),
    ).toHaveText(NOT_TRIED);
    await expectAbove(investigation, remediation, "investigation, then fixing");
    // The last step has no rail under it.
    await expect(page.getByTestId("ai-card-step-remediation-rail")).toHaveCount(
      0,
    );

    // Up there: leading Telemetry & AI right under the header, and no card of its own.
    await expectAbove(
      hero(page),
      aiCard,
      "AI card leads Telemetry & AI under the header",
    );
    await expect(card(page, "Remediation")).toHaveCount(0);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await expectNoErrorStates(page);
  });

  test("Show full report opens the report, its working and the verdict; Show less folds it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTwoSteps(page, "", "Not tried");

    await reportToggle(page).click();
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "true");
    await expect(reportToggle(page)).toHaveText("Show less");
    await expect(summarySection(page)).toContainText(INCIDENT_TLDR);
    await expect(reportSection(page)).toContainText(REPORT_CAVEAT);
    await expect(investigationDetails(page)).toBeVisible();
    await expect(page.getByText(VERDICT_QUESTION)).toBeVisible();
    // The verdict ends the report, and the toggle closes it.
    await expectAbove(
      page.getByText(VERDICT_QUESTION),
      reportToggle(page),
      "the verdict, then Show less",
    );
    expect(await panelsInsideTheCard(page)).toEqual([]);

    await reportToggle(page).click();
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "false");
    await expect(reportSection(page)).toHaveCount(0);
    await expect(foldedReportSummary(page)).toHaveText(INCIDENT_TLDR);
  });

  test("the header's View full report opens the folded report it jumps to", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTwoSteps(page, "", "Not tried");
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "false");

    await hero(page).getByRole("button", { name: "View full report" }).click();

    await expect(page.locator("#ai-investigation")).toBeFocused();
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "true");
    await expect(reportSection(page)).toContainText(REPORT_CAVEAT);
  });

  test("while the investigation runs, fixing waits for it, and says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { investigation, remediation } = await openTwoSteps(
      page,
      "ai=running&state=created",
      "Waiting",
    );

    await expect(stepPillWords(investigation, "investigation")).toHaveText(
      "Investigating…",
    );
    await expect(investigation).toHaveAttribute("data-indicator", "live");
    await expect(
      remediation.getByTestId("remediation-decision-line"),
    ).toHaveText(WAITING_FOR_INVESTIGATION);
    await expect(remediation).toHaveAttribute("data-indicator", "waiting");
    // Nothing to try again while it waits.
    await expect(remediation.getByTestId("remediation-try-again")).toHaveCount(
      0,
    );
  });

  test("fixing off: the step says why, and links to the switch (?fixing=off)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { remediation } = await openTwoSteps(page, "fixing=off", "Off");

    const line: Locator = remediation.getByTestId("remediation-decision-line");
    await expect(line.getByTestId("remediation-decision-text")).toHaveText(
      FIXING_OFF_LINE,
    );
    await expect(
      line.getByRole("link", { name: "Turn on for incidents" }),
    ).toHaveAttribute("href", INCIDENT_AI_SETTINGS_HREF);
    // Still off, and the incident is resolved: nothing to try again.
    await expect(remediation.getByTestId("remediation-try-again")).toHaveCount(
      0,
    );
  });

  test("turned on since: the line says it was off then and is on now, and Try again decides again", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { remediation } = await openTwoSteps(
      page,
      "state=created&fixing=off&switches=on",
      "Needs attention",
    );

    await expect(
      remediation.getByTestId("remediation-decision-text"),
    ).toHaveText(FIXING_ON_NOW_LINE);
    const tryAgain: Locator = remediation.getByTestId("remediation-try-again");
    await expect(tryAgain).toContainText(TRY_AGAIN_HINT);

    await tryAgain.getByRole("button", { name: "Try again" }).click();

    // Decided again, now: OneUptime AI started a fix, read at once.
    await expect(stepPillWords(remediation, "remediation")).toHaveText(
      "Fixing…",
    );
    await expect(remediation.getByTestId("remediation-decision")).toContainText(
      '"prod-eu-west-1"',
    );
    await expect(
      remediation.getByTestId("remediation-decision-text").first(),
    ).not.toHaveText(FIXING_ON_NOW_LINE);
    await expect(remediation.getByTestId("remediation-try-again")).toHaveCount(
      0,
    );
    /*
     * Try again is gone with the fix it started: the keyboard is on the
     * step's title, not at the top of the page.
     */
    await expect(stepTitle(page, STEP_TITLES_AND_PILLS[1]!)).toBeFocused();
    const requests: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/auto-remediation/try-again",
    );
    expect(requests).toHaveLength(1);
    expect(requests[0]?.body).toEqual({ incidentId: INCIDENT_ID });
  });

  test("?fail=try-again: the refusal says why, in a notice that can be put away", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { remediation } = await openTwoSteps(
      page,
      "state=created&fixing=off&switches=on&fail=try-again",
      "Needs attention",
    );

    await remediation.getByRole("button", { name: "Try again" }).click();

    const notice: Locator = remediation.getByTestId(
      "remediation-try-again-error",
    );
    await expect(notice).toContainText("OneUptime AI could not check again");
    await expect(notice).toContainText(TOO_SOON);
    await expect(notice).toHaveAttribute("role", "alert");
    expect(await frameLook(notice)).toEqual(NO_FRAME);
    // What it said before stays.
    await expect(
      remediation.getByTestId("remediation-decision-text"),
    ).toHaveText(FIXING_ON_NOW_LINE);

    await notice.getByRole("button", { name: "Dismiss" }).click();
    await expect(notice).toHaveCount(0);
  });

  test("the alert page has the same two steps, in its own words (?fixing=off)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { remediation } = await openTwoSteps(
      page,
      "fixing=off",
      "Off",
      ALERT_PATH,
    );

    await expect(
      remediation.getByTestId("remediation-decision-text"),
    ).toHaveText(
      '"Fix new alerts automatically" is off for this project, so OneUptime AI did not try to fix this alert.',
    );
    await expect(
      remediation.getByRole("link", { name: "Turn on for alerts" }),
    ).toHaveAttribute("href", ALERT_AI_SETTINGS_HREF);
    await expect(foldedReportSummary(page)).toHaveText(ALERT_TLDR);
    await expect(card(page, "Remediation")).toHaveCount(0);
  });

  test("a fix waiting for approval is what the pill says (?cloudfix=would-run)", async ({
    page,
  }: {
    page: Page;
  }) => {
    const { remediation } = await openTwoSteps(
      page,
      "cloudfix=would-run",
      "Needs your approval",
    );

    await expect(remediation).toHaveAttribute("data-indicator", "attention");
    /*
     * Folded to its sentence: Review and approve is the one press, and
     * nothing says what approving runs while nothing is shown.
     */
    await expect(
      remediation.getByTestId("remediation-approve-button"),
    ).toHaveCount(0);
    await expect(
      remediation.getByTestId("remediation-approval-note"),
    ).toHaveCount(0);
    await expect(
      remediation.getByRole("button", { name: "Dismiss fix" }),
    ).toHaveCount(0);
    await remediation
      .getByRole("button", { name: "Review and approve" })
      .click();
    await expect(
      remediation.getByTestId("remediation-approve-button"),
    ).toBeVisible();
    // What approving does, right over Approve & Run.
    await expect(
      remediation.getByTestId("remediation-approval-note"),
    ).toHaveText("Approving runs exactly what is shown, under your name.");
    // Nothing to try again beside a fix.
    await expect(remediation.getByTestId("remediation-try-again")).toHaveCount(
      0,
    );
    expect(await panelsInsideTheCard(page)).toEqual([]);
  });

  test.describe("the fix in the code the investigation recommends (?codefix=)", () => {
    const CASES: ReadonlyArray<{
      query: string;
      pill: string;
      text: string;
      link: string;
    }> = [
      {
        query: "codefix=writing",
        pill: "Fixing…",
        text: "OneUptime AI is writing a pull request that fixes the code.",
        link: "View progress",
      },
      {
        query: "codefix=opened",
        pill: "Pull request opened",
        text: "OneUptime AI opened a pull request that fixes the code.",
        link: "View pull request",
      },
      {
        query: "codefix=no-repository",
        pill: "Needs attention",
        text: "The investigation found the cause in the code, but no code repository is connected.",
        link: "Connect a repository",
      },
    ];

    for (const codeFix of CASES) {
      test(`${codeFix.query}: ${codeFix.pill}, with what came of it and where`, async ({
        page,
      }: {
        page: Page;
      }) => {
        const { remediation } = await openTwoSteps(
          page,
          codeFix.query,
          codeFix.pill,
        );

        const row: Locator = remediation.getByTestId("remediation-code-fix");
        await expect(row.getByTestId("remediation-code-fix-text")).toHaveText(
          codeFix.text,
        );
        await expect(
          row.getByRole("link", { name: codeFix.link }),
        ).toBeVisible();
        // OneUptime AI is trying (or one step from it): never "not tried".
        await expect(
          remediation.getByTestId("remediation-step-not-tried"),
        ).toHaveCount(0);
        const requests: Array<RecordedApiRequest> = await apiRequestsTo(
          page,
          "/ai-investigation/code-fix-suggestion",
        );
        expect(requests[0]?.body).toEqual({
          subjectType: "incident",
          subjectId: INCIDENT_ID,
        });
        expect(await panelsInsideTheCard(page)).toEqual([]);
      });
    }

    /*
     * Said with the settings of now: once fixing is on, the pull request
     * was not opened because OneUptime AI opens one on its own only when an
     * investigation finishes - never "turn on" a switch that is on.
     */
    test("codefix=act with fixing on now: why it did not open on its own, and no switch to turn on", async ({
      page,
    }: {
      page: Page;
    }) => {
      const { remediation } = await openTwoSteps(
        page,
        "state=created&fixing=off&switches=on&codefix=act",
        "Needs attention",
      );

      const row: Locator = remediation.getByTestId("remediation-code-fix");
      await expect(row.getByTestId("remediation-code-fix-why")).toHaveText(
        "OneUptime AI opens one on its own only when an investigation finishes, so open this one yourself.",
      );
      await expect(
        row.getByRole("button", { name: OPEN_FIX_PR, exact: true }),
      ).toBeEnabled();
      await expect(
        remediation.getByRole("link", { name: /^Turn on/ }),
      ).toHaveCount(0);
    });
  });

  for (const width of [1280, 390]) {
    for (const theme of ["light", "dark"]) {
      test(`both steps at ${width}px, ${theme}: titles, pills and lines fit, nothing scrolls sideways`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 1000 });
        const { investigation, remediation } = await openTwoSteps(
          page,
          `state=created&fixing=off&switches=on${theme === "dark" ? "&theme=dark" : ""}`,
          "Needs attention",
        );

        for (const step of STEP_TITLES_AND_PILLS) {
          const pill: Locator = page.getByTestId(`${step.testId}-pill`);
          expect(await isOverflowing(pill), `${step.pill} is cut off`).toBe(
            false,
          );
          const [title, pillBox] = (await documentBoxes(page, [
            stepTitle(page, step),
            pill,
          ])) as [Box, Box];
          // Beside its title while they fit, under it otherwise - never over it.
          expect(
            pillBox.y >= title.y - 8,
            `${step.pill} sits level with or below its title`,
          ).toBe(true);
          expect(title.height, `${step.title} is one line`).toBeLessThanOrEqual(
            28,
          );
        }

        /*
         * From sm up a step's body sits under its title, beside the rail; on
         * a phone it takes the card's width, under the mark, and the rail is
         * left out.
         */
        const [mark, body, title] = (await documentBoxes(page, [
          page.getByTestId("ai-card-step-investigation-mark"),
          page.getByTestId("ai-card-step-investigation-body"),
          stepTitle(page, STEP_TITLES_AND_PILLS[0]!),
        ])) as [Box, Box, Box];
        if (width < 640) {
          expect(body.x).toBeCloseTo(mark.x, 0);
          expect(body.y).toBeGreaterThanOrEqual(mark.y + mark.height);
          await expect(
            page.getByTestId("ai-card-step-investigation-rail"),
          ).toBeHidden();
        } else {
          expect(body.x).toBeCloseTo(title.x, 0);
          await expect(
            page.getByTestId("ai-card-step-investigation-rail"),
          ).toBeVisible();
        }

        await expect(
          remediation.getByRole("button", { name: "Try again" }),
        ).toBeVisible();
        await expect(investigation).toBeVisible();
        expect(await panelsInsideTheCard(page)).toEqual([]);
        await expectNoSidewaysScroll(page, { tolerance: 1 });
        await page.mouse.move(0, 0);
        await screenshotElement(
          investigationCard(page),
          `ai-card-two-steps-${width}-${theme}`,
        );
      });
    }
  }

  test("reads in German (?lang=de)", async ({ page }: { page: Page }) => {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "fixing=off&lang=de");
    const remediation: Locator = remediationStep(page);
    await expect(
      remediation.getByRole("heading", { level: 3, name: "Behebung" }),
    ).toBeVisible({ timeout: 30000 });
    await expect(
      investigationStep(page).getByRole("heading", {
        level: 3,
        name: "Untersuchung",
      }),
    ).toBeVisible();
    await expect(stepPillWords(remediation, "remediation")).toHaveText("Aus");
    await expect(
      stepPill(remediation, "remediation").getByTestId("status-badge-label"),
    ).toHaveText("Behebungsstatus, ");
    await expect(reportToggle(page)).toHaveText(
      "Vollständigen Bericht anzeigen",
    );
    await expect(
      remediation.getByRole("link", { name: "Für Vorfälle einschalten" }),
    ).toHaveAttribute("href", INCIDENT_AI_SETTINGS_HREF);
    await expectWhatHappenedSettled(page);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(investigationCard(page), "ai-card-two-steps-de");
  });

  for (const width of [1280, 390]) {
    test(`reads in Persian, right to left, at ${width}px (?lang=fa&dir=auto)`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 1000 });
      await openOnTab(
        page,
        INCIDENT_PATH,
        "telemetry-ai",
        "fixing=off&lang=fa&dir=auto",
      );
      const investigation: Locator = investigationStep(page);
      const remediation: Locator = remediationStep(page);
      await expect(
        remediation.getByRole("heading", { level: 3, name: "رفع مشکل" }),
      ).toBeVisible({ timeout: 30000 });
      await expect(
        investigation.getByRole("heading", { level: 3, name: "بررسی" }),
      ).toBeVisible();
      await expect(stepPillWords(remediation, "remediation")).toHaveText(
        "خاموش",
      );
      // Its name, heard first, apart from it by the Persian comma.
      await expect(
        stepPill(remediation, "remediation").getByTestId("status-badge-label"),
      ).toHaveText("وضعیت رفع مشکل، ");
      await expectWhatHappenedSettled(page);

      /*
       * The AI's answer is English here: it reads left to right, its full
       * stop at its end, while the step around it reads right to left.
       */
      const summary: Locator = foldedReportSummary(page);
      await expect(summary).toHaveAttribute("dir", "auto");
      expect(
        await summary.evaluate((element: Element): string => {
          return window.getComputedStyle(element).direction;
        }),
      ).toBe("ltr");
      expect(
        await remediation.evaluate((element: Element): string => {
          return window.getComputedStyle(element).direction;
        }),
      ).toBe("rtl");

      // Right to left: each step's mark is at the start, right of its title.
      for (const [step, testId] of [
        [investigation, "ai-card-step-investigation"],
        [remediation, "ai-card-step-remediation"],
      ] as Array<[Locator, string]>) {
        const [mark, title] = (await documentBoxes(page, [
          page.getByTestId(`${testId}-mark`),
          step.getByRole("heading", { level: 3 }).first(),
        ])) as [Box, Box];
        expect(
          mark.x,
          "the mark is at the start, on the right",
        ).toBeGreaterThan(title.x + title.width);
      }

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await page.mouse.move(0, 0);
      await screenshotElement(
        investigationCard(page),
        `ai-card-two-steps-fa-${width}`,
      );
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * A busy incident's fixes on the Remediation step (?fixes=many), from
 * block 43's UI review: "Please make the UI of this card better as well,
 * and make it a lot cleaner."
 *
 * A kubectl fix waiting for approval, a fix OneUptime AI made through the
 * project's MCP servers on its own (one change failed) and a runbook
 * someone approved, verified fixed. Each fix, and each of its commands,
 * says where it stands in words with a dot: the step's status is the
 * card's one pill. The fix that waits says what approving does right over
 * its Approve & Run, a refused press says why under the buttons that were
 * pressed, and nothing scrolls sideways.
 * ---------------------------------------------------------------------------
 */

const APPROVAL_NOTE: string =
  "Approving runs exactly what is shown, under your name.";

// The fix on the step whose name or buttons hold the given words.
/*
 * The names of the busy incident's fixes, as the step words them (issue
 * #6860): the cluster's round by its cluster, the rule's fix through MCP
 * servers by what it is.
 */
const CLUSTER_FIX_TITLE: string = 'Fix on cluster "prod-eu-west-1"';
const MCP_FIX_TITLE: string = "Fix through MCP servers";
/*
 * The cluster fix's plan, in the sixteen hex digits an approval names it by
 * (Common/Types/AutoRemediation/RemediationPlanFingerprint): the card sends
 * the fingerprint of the fix it shows with its Approve, so a fix that
 * changed since it was read is not approved from it.
 */
const CLUSTER_FIX_PLAN_FINGERPRINT: string = "b8a105d86cbc8afc";

function fixOnStep(page: Page, words: string): Locator {
  return remediationStep(page)
    .getByTestId("remediation-fix")
    .filter({ hasText: words });
}

/*
 * What is drawn as a pill inside an element: a shape rounded all round,
 * wider than it is tall, with a fill or a ring. A fact's dot is round but
 * not wide; a code chip and a button are not rounded all round. Each by the
 * words it draws: a step pill's name, heard first by a screen reader, is
 * hidden on screen (sr-only), so it is left out.
 */
async function pillsIn(locator: Locator): Promise<Array<string>> {
  return locator.evaluate((root: Element): Array<string> => {
    const pills: Array<string> = [];
    const drawnWords: (element: Element) => string = (
      element: Element,
    ): string => {
      const copy: Element = element.cloneNode(true) as Element;

      for (const hidden of Array.from(copy.querySelectorAll(".sr-only"))) {
        hidden.remove();
      }

      return (copy.textContent || "").trim();
    };

    for (const element of Array.from(root.querySelectorAll("*"))) {
      const style: CSSStyleDeclaration = window.getComputedStyle(element);
      const rect: DOMRect = element.getBoundingClientRect();

      if (rect.height === 0 || rect.width <= rect.height * 1.5) {
        continue;
      }

      const isRoundAllRound: boolean =
        parseFloat(style.borderTopLeftRadius) >= rect.height / 2 - 1;
      const isFilled: boolean =
        style.backgroundColor !== "rgba(0, 0, 0, 0)" ||
        style.boxShadow !== "none";

      if (isRoundAllRound && isFilled) {
        pills.push(drawnWords(element));
      }
    }

    return pills;
  });
}

async function openManyFixes(
  page: Page,
  query: string = "",
  options: { isFolded?: boolean } = {},
): Promise<void> {
  await openOnTab(
    page,
    INCIDENT_PATH,
    "telemetry-ai",
    `fixes=many${query ? `&${query}` : ""}`,
  );
  await expect(remediationStep(page)).toBeVisible({ timeout: 30000 });
  await expect(
    remediationStep(page).getByTestId("remediation-fix"),
  ).toHaveCount(3, { timeout: 30000 });

  // Each fix of commands or changes is folded to its sentence: opened here.
  if (!options.isFolded) {
    await openEveryFix(page);
  }

  await expectWhatHappenedSettled(page);
}

test.describe("a busy incident's fixes on the Remediation step read as lines (?fixes=many)", () => {
  test("each fix says where it stands in words with a dot, the waiting one what approving does over its Approve & Run, and the step's status is the one pill", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page);
    const remediation: Locator = remediationStep(page);

    await expect(stepPillWords(remediation, "remediation")).toHaveText(
      "Needs your approval",
    );
    await expect(
      remediation.getByTestId("remediation-approval-note"),
    ).toHaveText(APPROVAL_NOTE);
    await expect(
      remediation.getByTestId("remediation-approval-note"),
    ).toHaveCount(1);

    // The kubectl fix that waits: its facts, and no chip that repeats kubectl.
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);
    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Waiting for approval",
    );
    // The note is the waiting fix's own, right over its Approve & Run.
    await expect(kubectl.getByTestId("remediation-approval-note")).toHaveText(
      APPROVAL_NOTE,
    );
    await expect(kubectl.getByTestId("remediation-command-tier")).toHaveText([
      "safe change",
      "riskier change",
    ]);
    await expect(
      kubectl.getByTestId("remediation-command-approval"),
    ).toHaveText(["needs approval", "needs approval"]);
    await expect(
      kubectl.getByTestId("remediation-command-program"),
    ).toHaveCount(0);
    await expect(
      kubectl.getByText(
        "kubectl rollout restart deployment/checkout-api -n checkout",
        { exact: true },
      ),
    ).toBeVisible();

    // The fix through MCP servers: the change that failed is said in red.
    const mcp: Locator = fixOnStep(page, MCP_FIX_TITLE);
    await expect(mcp.getByTestId("remediation-fix-status")).toHaveText(
      "Auto-executed",
    );
    await expect(
      mcp.getByTestId("remediation-mcp-tool-call-status"),
    ).toHaveText(["Done", "Failed"]);
    await expect(
      mcp.getByTestId("remediation-mcp-tool-call-status").last(),
    ).toHaveAttribute("data-alarming", "true");
    await expect(mcp.getByTestId("remediation-mcp-tool-name")).toHaveText([
      "set_flag",
      "post_update",
    ]);

    // The runbook someone approved, verified fixed.
    const runbook: Locator = fixOnStep(page, "Restart checkout-api pods");
    await expect(runbook.getByTestId("remediation-fix-status")).toHaveText(
      "Approved & started",
    );
    await expect(
      runbook.getByTestId("remediation-fix-verification"),
    ).toHaveText("Verified fixed");
    await expect(
      runbook.getByRole("button", { name: "View Execution" }),
    ).toBeVisible();

    // No pill in the step's body: the step's status is the card's one pill.
    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
    ).toEqual([]);
    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-status")),
    ).toEqual(["Needs your approval"]);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await expectNoErrorStates(page);
    await page.mouse.move(0, 0);
    await screenshotElement(remediation, "ai-card-fixes-many-1280");
  });

  for (const [width, theme] of [
    [390, "light"],
    [390, "dark"],
    [1280, "dark"],
  ] as Array<[number, string]>) {
    test(`at ${width}px, ${theme}: the facts wrap as words, the buttons are as wide as their words, nothing scrolls sideways`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 1000 });
      await openManyFixes(page, theme === "dark" ? "theme=dark" : "");

      const body: Locator = page.getByTestId("ai-card-step-remediation-body");
      const approve: Locator = fixOnStep(page, CLUSTER_FIX_TITLE).getByTestId(
        "remediation-approve-button",
      );
      const facts: Array<Locator> = await body
        .locator("[data-testid^='remediation-'][data-alarming]")
        .all();
      const [bodyBox, approveBox, ...factBoxes] = await documentBoxes(page, [
        body,
        approve,
        ...facts,
      ]);
      // Below md a Button fills its row; on the step it keeps its words' width.
      expect(approveBox!.width).toBeLessThan(bodyBox!.width * 0.6);
      expect(approveBox!.x + approveBox!.width).toBeLessThanOrEqual(
        bodyBox!.x + bodyBox!.width + 1,
      );

      for (const box of factBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(bodyBox!.x - 1);
        expect(box.x + box.width).toBeLessThanOrEqual(
          bodyBox!.x + bodyBox!.width + 1,
        );
      }

      expect(await pillsIn(body)).toEqual([]);
      expect(await panelsInsideTheCard(page)).toEqual([]);
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await page.mouse.move(0, 0);
      await screenshotElement(
        remediationStep(page),
        `ai-card-fixes-many-${width}-${theme}`,
      );
    });
  }

  test("in Persian at 390px: the step reads right to left, and what OneUptime AI wrote in English left to right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 1000 });
    await openManyFixes(page, "lang=fa&dir=auto");

    const kubectl: Locator = fixOnStep(page, "prod-eu-west-1");
    const directionOf: (locator: Locator) => Promise<string> = async (
      locator: Locator,
    ): Promise<string> => {
      return locator.evaluate((element: Element): string => {
        return window.getComputedStyle(element).direction;
      });
    };

    expect(await directionOf(remediationStep(page))).toBe("rtl");
    // The fix's facts are the reader's words: right to left.
    expect(
      await directionOf(kubectl.getByTestId("remediation-fix-status")),
    ).toBe("rtl");
    // The AI's English reason for a command reads left to right.
    expect(
      await directionOf(
        kubectl.getByTestId("remediation-command-rationale").first(),
      ),
    ).toBe("ltr");
    // So does the agent's answer, and the verification's note.
    expect(
      await directionOf(
        fixOnStep(page, "Restart checkout-api pods").getByTestId(
          "remediation-fix-verification-note",
        ),
      ),
    ).toBe("ltr");
    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
    ).toEqual([]);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(remediationStep(page), "ai-card-fixes-many-fa-390");
  });

  test("Approve & Run runs the fix: its commands say Succeeded, and nothing waits for approval any more", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page);
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);

    await kubectl.getByTestId("remediation-approve-button").click();

    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Approved & started",
    );
    await expect(
      kubectl.getByTestId("remediation-command-execution"),
    ).toHaveText(["Succeeded", "Succeeded"]);
    await expect(
      remediationStep(page).getByTestId("remediation-approval-note"),
    ).toHaveCount(0);
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).toHaveText("Fixed");
    const approvals: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/auto-remediation/approve",
    );
    expect(approvals).toHaveLength(1);
    expect(approvals[0]?.body).toEqual({
      suggestionId: uuid("93000000", 2),
      // The fix the card shows, by its fingerprint.
      expectedPlanFingerprint: CLUSTER_FIX_PLAN_FINGERPRINT,
    });
  });

  test("?fail=approve at 390px: the refusal is said under the buttons that were pressed, in sight", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openManyFixes(page, "fail=approve");
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);

    await kubectl.getByTestId("remediation-approve-button").click();

    const refusal: Locator = kubectl.getByTestId("remediation-action-error");
    await expect(refusal).toContainText(
      "Could not save your action: the fix was not approved and nothing ran",
    );
    await expect(refusal).toContainText(
      'Fixes were turned off for cluster "prod-eu-west-1" after this fix was proposed.',
    );
    await expect(refusal).toHaveAttribute("role", "alert");
    // Right under the buttons that were pressed, where the reader is looking.
    const [actions, notice] = (await documentBoxes(page, [
      kubectl.getByTestId("remediation-fix-actions"),
      refusal,
    ])) as [Box, Box];
    expect(notice.y).toBeGreaterThanOrEqual(actions.y + actions.height - 1);
    expect(notice.y - (actions.y + actions.height)).toBeLessThan(40);
    await expect(refusal).toBeInViewport();
    await expect(
      remediationStep(page).getByTestId("remediation-action-error"),
    ).toHaveCount(1);
    // The fix still waits.
    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Waiting for approval",
    );
    expect(await frameLook(refusal)).toEqual(NO_FRAME);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });
});

/*
 * A FIX, STEP BY STEP (issue #5598): each fix reads as the steps it went
 * through, in the order they happened - planned, approved, ran, recovered
 * or not, rolled back - each one line with when it happened and why or
 * what went wrong, a failure in red beside where the fix stands, and each
 * step with more to read opening on its own press. A fix that waits for
 * approval is approved with its commands in sight: Review and approve opens
 * its plan, with Approve & Run under it.
 */
const KUBECTL_FIX_PLAN: string = "Planned 2 commands on cluster prod-eu-west-1";
const MCP_FIX_PLAN: string =
  "Planned 2 changes through Feature flags and Status page";

// A fix's step of the given kind, and the words of its title.
function fixStep(fix: Locator, kind: string): Locator {
  return fix.locator(
    `[data-testid='remediation-fix-step'][data-step='${kind}']`,
  );
}

async function stepTitles(fix: Locator): Promise<Array<string>> {
  return fix.getByTestId("remediation-fix-step-title").allTextContents();
}

test.describe("a busy incident's fixes, step by step (?fixes=many)", () => {
  test("each fix reads as its steps, a failure in red, and the plan of the one that waits one press from Approve & Run", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page, "", { isFolded: true });
    const remediation: Locator = remediationStep(page);
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);
    const mcp: Locator = fixOnStep(page, MCP_FIX_TITLE);
    const runbook: Locator = fixOnStep(page, "Restart checkout-api pods");

    // The order OneUptime AI tried them in: the oldest first.
    expect(
      await remediation.getByTestId("remediation-fix-title").allTextContents(),
    ).toEqual([
      'Runbook "Restart checkout-api pods"',
      MCP_FIX_TITLE,
      CLUSTER_FIX_TITLE,
    ]);

    expect(await stepTitles(runbook)).toEqual([
      "Picked this runbook",
      "Approved",
      "Started the runbook",
      "Recovered",
    ]);
    await expect(
      fixStep(runbook, "verify").getByTestId(
        "remediation-fix-verification-note",
      ),
    ).toHaveText("p95 latency was back under 500 ms 4 minutes after the run.");
    await expect(
      fixStep(runbook, "run").getByRole("button", { name: "View Execution" }),
    ).toBeVisible();

    expect(await stepTitles(mcp)).toEqual([
      MCP_FIX_PLAN,
      "Approved automatically",
      "1 of 2 changes failed",
    ]);
    await expect(fixStep(mcp, "run")).toHaveAttribute("data-tone", "failed");
    await expect(
      fixStep(mcp, "run").getByTestId("remediation-fix-step-summary"),
    ).toHaveText("The server did not answer within 30 seconds.");
    const failed: Locator = mcp.getByTestId("remediation-fix-failed-count");
    await expect(failed).toHaveText("1 failed");
    await expect(failed).toHaveAttribute("data-alarming", "true");
    await expect(mcp.getByTestId("remediation-mcp-tool-call")).toHaveCount(0);

    expect(await stepTitles(kubectl)).toEqual([
      KUBECTL_FIX_PLAN,
      "Needs your approval",
    ]);
    await expect(
      kubectl.getByTestId("remediation-fix-details-toggle"),
    ).toHaveText("Review and approve");
    await expect(kubectl.getByTestId("remediation-command")).toHaveCount(0);
    await expect(kubectl.getByTestId("remediation-approve-button")).toHaveCount(
      0,
    );
    /*
     * It is decided with its commands in sight: its plan's own press, and
     * Review and approve, are all it offers until its plan is open.
     */
    await expect(kubectl.getByRole("button")).toHaveCount(2);
    await expect(
      kubectl.getByRole("button", { name: "Dismiss fix" }),
    ).toHaveCount(0);
    await expect(kubectl.getByTestId("remediation-approval-note")).toHaveCount(
      0,
    );

    const closed: Box = await documentBox(
      remediation.getByTestId("remediation-fixes"),
    );
    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
    ).toEqual([]);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(remediation, "ai-card-fixes-steps-1280");

    // One press: the kubectl fix's plan, and Approve & Run under it.
    const toggle: Locator = kubectl.getByTestId(
      "remediation-fix-details-toggle",
    );
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(toggle).toHaveText("Hide details");
    const plan: Locator = fixStep(kubectl, "plan");
    await expect(plan.getByTestId("remediation-command")).toHaveCount(2);
    // Why, shown first: never one more press inside the opened plan.
    await expect(plan.getByTestId("remediation-fix-reasoning")).toHaveText(
      "The pool exhaustion follows the 17:52 restart. Restarting the deployment brings the configured pool back.",
    );
    await expect(kubectl.getByText("Show reasoning")).toHaveCount(0);
    const [details, note, approve, dismiss] = (await documentBoxes(page, [
      plan.getByTestId("remediation-fix-step-details"),
      kubectl.getByTestId("remediation-approval-note"),
      kubectl.getByTestId("remediation-approve-button"),
      kubectl.getByRole("button", { name: "Dismiss fix" }),
    ])) as [Box, Box, Box, Box];
    // Under the commands: what approving does, then Approve & Run and Dismiss.
    expect(note.y).toBeGreaterThan(details.y + details.height - 1);
    expect(approve.y).toBeGreaterThan(note.y + note.height - 1);
    expect(Math.abs(dismiss.y - approve.y)).toBeLessThan(2);
    expect(dismiss.x).toBeGreaterThan(approve.x + approve.width);

    // Each change through MCP servers, once the run that made them is open.
    await fixStep(mcp, "run")
      .getByTestId("remediation-fix-step-toggle")
      .click();
    expect(
      await mcp
        .getByTestId("remediation-mcp-tool-call-status")
        .allTextContents(),
    ).toEqual(["Done", "Failed"]);

    // Closed, the three fixes take a fraction of the room they take open.
    await openEveryFix(page);
    const opened: Box = await documentBox(
      remediation.getByTestId("remediation-fixes"),
    );
    expect(closed.height).toBeLessThan(opened.height * 0.6);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await expectNoErrorStates(page);
  });

  for (const [width, theme] of [
    [390, "light"],
    [390, "dark"],
  ] as Array<[number, string]>) {
    test(`at ${width}px, ${theme}: each fix is a few lines, and nothing scrolls sideways`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 1000 });
      await openManyFixes(page, theme === "dark" ? "theme=dark" : "", {
        isFolded: true,
      });
      const remediation: Locator = remediationStep(page);

      const titleLocators: Array<Locator> = await remediation
        .getByTestId("remediation-fix-step-title")
        .all();
      const [body, ...titleBoxes] = await documentBoxes(page, [
        page.getByTestId("ai-card-step-remediation-body"),
        ...titleLocators,
      ]);
      for (const box of titleBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(body!.x - 1);
        expect(box.x + box.width).toBeLessThanOrEqual(
          body!.x + body!.width + 1,
        );
      }
      // Each fix, closed, is a third of a phone's screen at most.
      for (const fix of await remediation
        .getByTestId("remediation-fix")
        .all()) {
        expect((await documentBox(fix)).height).toBeLessThan(340);
      }

      expect(
        await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
      ).toEqual([]);
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await page.mouse.move(0, 0);
      await screenshotElement(
        remediation,
        `ai-card-fixes-steps-${width}-${theme}`,
      );
    });
  }

  test("by keyboard: Review and approve opens the plan and keeps the keyboard, and Tab goes on to Approve & Run, then Dismiss", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page, "", { isFolded: true });
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);
    const toggle: Locator = kubectl.getByTestId(
      "remediation-fix-details-toggle",
    );

    await toggle.focus();
    await page.keyboard.press("Enter");

    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(toggle).toBeFocused();
    const controls: string | null = await toggle.getAttribute("aria-controls");
    expect(controls).toBeTruthy();
    await expect(
      fixStep(kubectl, "plan").getByTestId("remediation-fix-step-details"),
    ).toHaveAttribute("id", controls!);
    await expect(
      kubectl.getByTestId("remediation-approve-button"),
    ).toBeVisible();

    // From the press, Tab stays inside the fix until Approve & Run, then Dismiss.
    const stops: Array<{ isInFix: boolean; name: string }> = [];
    for (let stop: number = 0; stop < 12; stop++) {
      await page.keyboard.press("Tab");
      const focused: { isInFix: boolean; name: string } =
        await kubectl.evaluate(
          (fix: Element): { isInFix: boolean; name: string } => {
            const active: Element | null = document.activeElement;
            return {
              isInFix: Boolean(active && fix.contains(active)),
              name:
                active?.getAttribute("data-testid") ||
                (active?.textContent || "").trim(),
            };
          },
        );
      stops.push(focused);
      if (focused.name === "remediation-approve-button") {
        break;
      }
    }
    expect(stops[stops.length - 1]?.name).toBe("remediation-approve-button");
    expect(
      stops.every((stop: { isInFix: boolean }): boolean => {
        return stop.isInFix;
      }),
    ).toBe(true);
    await page.keyboard.press("Tab");
    await expect(
      kubectl.getByRole("button", { name: "Dismiss fix" }),
    ).toBeFocused();

    await toggle.focus();
    await page.keyboard.press("Enter");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toBeFocused();
    await expect(kubectl.getByTestId("remediation-approve-button")).toHaveCount(
      0,
    );

    // A step's own press opens it by keyboard too, and keeps the keyboard.
    const mcpRun: Locator = fixStep(
      fixOnStep(page, MCP_FIX_TITLE),
      "run",
    ).getByTestId("remediation-fix-step-toggle");
    await mcpRun.focus();
    await page.keyboard.press("Enter");
    await expect(mcpRun).toHaveAttribute("aria-expanded", "true");
    await expect(mcpRun).toBeFocused();
  });

  test("in Persian at 390px: each step reads right to left, its names in place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 1000 });
    await openManyFixes(page, "lang=fa&dir=auto", { isFolded: true });
    const kubectl: Locator = fixOnStep(page, "prod-eu-west-1");
    const plan: Locator = fixStep(kubectl, "plan").getByTestId(
      "remediation-fix-step-title",
    );

    await expect(plan).toContainText("prod-eu-west-1");
    expect(
      await plan.evaluate((element: Element): string => {
        return window.getComputedStyle(element).direction;
      }),
    ).toBe("rtl");
    await expect(
      kubectl.getByTestId("remediation-fix-details-toggle"),
    ).toHaveText("بررسی و تأیید");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "ai-card-fixes-steps-fa-390",
    );
  });
});

/*
 * TWO PEOPLE APPROVE A RISKIER FIX (?approvals=, #6148's follow-ups): where
 * the project asks for it, the kubectl fix - its scale is a riskier change -
 * says two people must approve it. The first approval's press says Approve
 * and runs nothing; the fix then names who approved it first and waits for
 * someone else, offering its first approver no Approve at all; the second
 * approval, by someone else, runs it.
 */
const TWO_APPROVALS_WORDS: {
  yoursIsTheFirst: string;
  yoursRunsIt: string;
  youApprovedFirst: string;
  firstApprovalNote: string;
  alreadyApprovedTitle: string;
  alreadyApprovedMessage: string;
} = {
  yoursIsTheFirst:
    "Two people must approve this riskier fix. Yours is the first.",
  yoursRunsIt:
    "Two people must approve this riskier fix. Your approval runs it.",
  youApprovedFirst:
    "You approved it first. It runs once someone else approves it too.",
  // What the press will do, read before it.
  firstApprovalNote:
    "Your approval alone runs nothing: the fix runs once someone else approves it too.",
  // A first approver's press refused: their approval stands, one calm line.
  alreadyApprovedTitle: "You already approved this fix",
  alreadyApprovedMessage:
    "You already approved this fix. It holds a riskier change, and this project asks two people to approve one, so it runs once someone else approves it too.",
};

// A step's title and the line under it, as the reader reads them.
async function stepWords(
  fix: Locator,
  kind: string,
): Promise<{ title: string; summary: string }> {
  const step: Locator = fixStep(fix, kind);

  return {
    title: await readWords(step.getByTestId("remediation-fix-step-title")),
    summary:
      (await step.getByTestId("remediation-fix-step-summary").count()) > 0
        ? await readWords(step.getByTestId("remediation-fix-step-summary"))
        : "",
  };
}

test.describe("two people approve a riskier fix (?approvals=)", () => {
  test("on: the riskier fix says two must approve it, its press says Approve, and the first approval runs nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page, "approvals=on");
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);
    const approve: Locator = kubectl.getByTestId("remediation-approve-button");

    expect(await stepTitles(kubectl)).toEqual([
      KUBECTL_FIX_PLAN,
      "Needs your approval",
    ]);
    expect(await stepWords(kubectl, "approval")).toEqual({
      title: "Needs your approval",
      summary: TWO_APPROVALS_WORDS.yoursIsTheFirst,
    });
    // The first of two runs nothing: its press says so, and so does its note.
    await expect(approve).toHaveText("Approve");
    await expect(kubectl.getByTestId("remediation-approval-note")).toHaveText(
      TWO_APPROVALS_WORDS.firstApprovalNote,
    );
    await page.mouse.move(0, 0);
    await screenshotElement(kubectl, "ai-card-two-approvals-on-1280");

    await approve.click();

    // Recorded, and nothing ran: the fix waits for someone else's approval.
    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Waiting for a second approval",
    );
    await expect
      .poll(() => {
        return stepWords(kubectl, "firstApproval");
      })
      .toEqual({ title: "Approved by Maya Chen", summary: "" });
    expect(await stepWords(kubectl, "approval")).toEqual({
      title: "Needs a second approval",
      summary: TWO_APPROVALS_WORDS.youApprovedFirst,
    });
    await expect(fixStep(kubectl, "run")).toHaveCount(0);
    // No Approve for the first approver; Dismiss is still theirs.
    await expect(approve).toHaveCount(0);
    await expect(
      kubectl.getByTestId("remediation-fix-details-toggle"),
    ).toHaveCount(0);
    await expect(
      kubectl.getByRole("button", { name: "Dismiss fix" }),
    ).toBeVisible();
    // Nothing else waits for the reader: the step says a second is needed.
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).toHaveText("Needs a second approval");

    const approvals: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/auto-remediation/approve",
    );
    expect(approvals).toHaveLength(1);
    expect(approvals[0]?.body).toEqual({
      suggestionId: uuid("93000000", 2),
      expectedPlanFingerprint: CLUSTER_FIX_PLAN_FINGERPRINT,
      /*
       * It records the first of two approvals, and says so: had someone
       * approved first meanwhile, the server would run nothing on it.
       */
      expectedApprovalStep: "first",
    });
    await expect(
      remediationStep(page).getByTestId("remediation-action-error"),
    ).toHaveCount(0);
    await expect(
      remediationStep(page).getByTestId("remediation-already-approved"),
    ).toHaveCount(0);
    /*
     * The button pressed is gone and nothing ran: a screen reader is told
     * so, politely, while the steps show it on screen.
     */
    const announcement: Locator = kubectl.getByTestId(
      "remediation-fix-announcement",
    );
    await expect(announcement).toHaveAttribute("role", "status");
    await expect(announcement).toHaveText(TWO_APPROVALS_WORDS.youApprovedFirst);
    await expectNoErrorStates(page);
    await page.mouse.move(0, 0);
    await screenshotElement(kubectl, "ai-card-two-approvals-mine-1280");
  });

  test("first: Jordan Patel approved it first in Slack, and the reader's Approve & Run runs it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page, "approvals=first");
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);
    const approve: Locator = kubectl.getByTestId("remediation-approve-button");

    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Waiting for a second approval",
    );
    expect(await stepWords(kubectl, "firstApproval")).toEqual({
      title: "Approved by Jordan Patel in Slack",
      summary: "",
    });
    expect(await stepWords(kubectl, "approval")).toEqual({
      title: "Needs a second approval",
      summary: TWO_APPROVALS_WORDS.yoursRunsIt,
    });
    // The second approval runs the fix: its press and its note say so.
    await expect(approve).toHaveText("Approve & Run");
    await expect(kubectl.getByTestId("remediation-approval-note")).toHaveText(
      APPROVAL_NOTE,
    );
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).toHaveText("Needs your approval");
    await page.mouse.move(0, 0);
    await screenshotElement(kubectl, "ai-card-two-approvals-first-1280");

    await approve.click();

    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Approved & started",
    );
    await expect(
      kubectl.getByTestId("remediation-command-execution"),
    ).toHaveText(["Succeeded", "Succeeded"]);
    // Both approvals stay in its story: Jordan's first, then the reader's.
    expect(await stepWords(kubectl, "firstApproval")).toEqual({
      title: "Approved by Jordan Patel in Slack",
      summary: "",
    });
    await expect(
      remediationStep(page).getByTestId("remediation-approval-note"),
    ).toHaveCount(0);
    await expectNoErrorStates(page);
  });

  test("mine, at 390px dark: the first approver is offered no Approve, is told why, and nothing scrolls sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 1000 });
    await openManyFixes(page, "approvals=mine&theme=dark");
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);

    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Waiting for a second approval",
    );
    expect(await stepWords(kubectl, "firstApproval")).toEqual({
      title: "Approved by Maya Chen",
      summary: "",
    });
    expect(await stepWords(kubectl, "approval")).toEqual({
      title: "Needs a second approval",
      summary: TWO_APPROVALS_WORDS.youApprovedFirst,
    });
    await expect(kubectl.getByTestId("remediation-approve-button")).toHaveCount(
      0,
    );
    await expect(
      kubectl.getByRole("button", { name: "Dismiss fix" }),
    ).toBeVisible();
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).toHaveText("Needs a second approval");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(kubectl, "ai-card-two-approvals-mine-390-dark");
  });

  test("on, approved meanwhile from another tab: the card's press says in one calm line that it was already approved, and the fix then waits for someone else", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openManyFixes(page, "approvals=on");
    const kubectl: Locator = fixOnStep(page, CLUSTER_FIX_TITLE);
    const approve: Locator = kubectl.getByTestId("remediation-approve-button");
    await expect(approve).toHaveText("Approve");

    // The reader's first approval, given elsewhere while this tab was open.
    const elsewhere: FixtureApiResult = await callFixtureApi(
      page,
      "POST",
      "/auto-remediation/approve",
      { suggestionId: uuid("93000000", 2) },
    );
    expect(elsewhere.status).toBe(200);
    expect(elsewhere.data?.["isWaitingForSecondApproval"]).toBe(true);

    await approve.click();

    /*
     * The server refused the press (RemediationApproval: the same person
     * cannot approve twice), but the reader's approval stands: one calm
     * line, a status rather than an alert, and the steps above say the
     * rest - never the server's sentence a third time.
     */
    const notice: Locator = kubectl.getByTestId("remediation-already-approved");
    await expect(notice).toHaveText(TWO_APPROVALS_WORDS.alreadyApprovedTitle);
    await expect(notice).toHaveAttribute("role", "status");
    await expect(kubectl).not.toContainText(
      TWO_APPROVALS_WORDS.alreadyApprovedMessage,
    );
    await expect(kubectl.getByTestId("remediation-action-error")).toHaveCount(
      0,
    );
    await expect(kubectl.getByTestId("remediation-fix-status")).toHaveText(
      "Waiting for a second approval",
    );
    expect(await stepWords(kubectl, "approval")).toEqual({
      title: "Needs a second approval",
      summary: TWO_APPROVALS_WORDS.youApprovedFirst,
    });
    await expect(approve).toHaveCount(0);
    await expect(fixStep(kubectl, "run")).toHaveCount(0);
    await page.mouse.move(0, 0);
    await screenshotElement(kubectl, "ai-card-two-approvals-refused-1280");
  });
});

/*
 * A FIX THAT DID NOT WORK, STEP BY STEP (?fixes=rolled-back, issue #5598):
 * the Remediation step the issue showed - a kubectl fix OneUptime AI ran on
 * its own, after which the incident did not recover, so the change was
 * undone; the runbooks it looked through; and a second round that found no
 * safe fix - reads as what happened, in order, and each step opens to why,
 * the commands that ran and what they printed.
 */
async function openRolledBackFixes(
  page: Page,
  query: string = "",
): Promise<void> {
  await openOnTab(
    page,
    INCIDENT_PATH,
    "telemetry-ai",
    `fixes=rolled-back${query ? `&${query}` : ""}`,
  );
  await expect(remediationStep(page)).toBeVisible({ timeout: 30000 });
  await expect(
    remediationStep(page).getByTestId("remediation-fix"),
  ).toHaveCount(3, { timeout: 30000 });
  await expectWhatHappenedSettled(page);
}

test.describe("a fix that did not work, step by step (?fixes=rolled-back)", () => {
  test("planned, approved automatically, ran, did not recover, rolled back; then no runbook, and no safe fix", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRolledBackFixes(page);
    const remediation: Locator = remediationStep(page);
    const [ran, noRunbook, secondRound] = await remediation
      .getByTestId("remediation-fix")
      .all();

    await expect(stepPillWords(remediation, "remediation")).toHaveText(
      "Didn't work",
    );
    expect(await stepTitles(ran!)).toEqual([
      "Planned 1 command on cluster prod-eu-west-1",
      "Approved automatically",
      "Ran 1 command",
      "Did not recover",
      "Rolled back 1 command",
    ]);
    expect(
      await ran!
        .getByTestId("remediation-fix-step")
        .evaluateAll((steps: Array<Element>): Array<string | null> => {
          return steps.map((step: Element): string | null => {
            return step.getAttribute("data-tone");
          });
        }),
    ).toEqual(["done", "done", "done", "failed", "done"]);
    /*
     * When each happened, on the pinned clock: the same day, so the time
     * alone, in the reader's clock (en-US: twelve hours).
     */
    expect(
      await ran!.getByTestId("remediation-fix-step-time").allTextContents(),
    ).toEqual(["6:04 PM", "6:04 PM", "6:14 PM", "6:14 PM"]);
    await expect(
      fixStep(ran!, "verify").getByTestId("remediation-fix-verification-note"),
    ).toContainText("did not recover within the verification window");

    expect(await stepTitles(noRunbook!)).toEqual([
      "Found no runbook that applies",
    ]);
    expect(await stepTitles(secondRound!)).toEqual(["Found no safe fix"]);
    await expect(
      fixStep(secondRound!, "plan").getByTestId("remediation-fix-step-summary"),
    ).toContainText("would repeat the change that was just rolled back");

    // Nothing is open until it is asked for.
    await expect(
      remediation.getByTestId("remediation-fix-step-details"),
    ).toHaveCount(0);
    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
    ).toEqual([]);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(remediation, "remediation-fix-steps-rolled-back");
  });

  test("each step opens to more: why and the command, the command as it ran and what it printed, the undo as it ran", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRolledBackFixes(page);
    const ran: Locator = remediationStep(page)
      .getByTestId("remediation-fix")
      .first();

    await fixStep(ran, "plan")
      .getByTestId("remediation-fix-step-toggle")
      .click();
    const plan: Locator = fixStep(ran, "plan");
    await expect(plan.getByTestId("remediation-fix-reasoning")).toContainText(
      "HPA is pinned at its 3-replica ceiling",
    );
    const command: Locator = plan.getByTestId("remediation-command");
    await expect(command).toContainText(
      "kubectl set resources deployment/checkout-api -n checkout -c checkout-api --requests=memory=1Gi",
    );
    await expect(command.getByTestId("remediation-command-tier")).toHaveText(
      "riskier change",
    );
    await expect(
      command.getByTestId("remediation-command-approval"),
    ).toHaveText("auto-approved");
    await expect(
      command.getByTestId("remediation-command-gitops"),
    ).toContainText("Temporary fix");

    await fixStep(ran, "run")
      .getByTestId("remediation-fix-step-toggle")
      .click();
    const run: Locator = fixStep(ran, "run").getByTestId(
      "remediation-command-run",
    );
    await expect(run.getByTestId("remediation-command-execution")).toHaveText(
      "Succeeded",
    );
    await expect(run.getByTestId("remediation-command-duration")).toHaveText(
      "3s",
    );
    await expect(run.getByTestId("remediation-command-output")).toHaveText(
      "deployment.apps/checkout-api resource requirements updated",
    );
    await expect(run.getByTestId("remediation-command-exit-code")).toHaveText(
      "Exit code: 0",
    );

    await fixStep(ran, "rollback")
      .getByTestId("remediation-fix-step-toggle")
      .click();
    const undo: Locator = fixStep(ran, "rollback").getByTestId(
      "remediation-rollback-outcome",
    );
    await expect(undo.getByTestId("remediation-command-line")).toHaveText(
      "kubectl rollout undo deployment/checkout-api -n checkout",
    );
    await expect(undo.getByTestId("remediation-command-output")).toHaveText(
      "deployment.apps/checkout-api rolled back",
    );

    expect(await panelsInsideTheCard(page)).toEqual([]);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-fix-steps-rolled-back-open",
    );
  });

  /*
   * Its Helm release's next upgrade would put the change back, which is
   * what a step's pull request to the release's code is for (#13281). But
   * this fix did not work and was rolled back, and the next round says
   * repeating the change is not safe: no step of it offers a pull request
   * that would keep the change (#13481). Whether one was asked for before
   * the rollback is still read, once for the fix: none was.
   */
  test("offers no pull request to the code: the fix did not work and was rolled back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRolledBackFixes(page);
    await openEveryFix(page);
    const ran: Locator = remediationStep(page)
      .getByTestId("remediation-fix")
      .first();

    // Its plan still says the change was a temporary fix, and how it ran is in sight.
    await expect(
      fixStep(ran, "plan").getByTestId("remediation-command-gitops"),
    ).toContainText("Temporary fix");
    await expect(
      fixStep(ran, "run")
        .getByTestId("remediation-command-run")
        .getByTestId("remediation-command-execution"),
    ).toHaveText("Succeeded");
    await expect
      .poll(async (): Promise<Array<Record<string, unknown>>> => {
        return (
          await apiRequestsTo(page, "/auto-remediation/declared-code-changes")
        ).map((request: RecordedApiRequest): Record<string, unknown> => {
          return request.body;
        });
      })
      .toEqual([{ suggestionId: uuid("93000000", 5) }]);

    await expect(
      remediationStep(page).getByTestId("declared-code-change"),
    ).toHaveCount(0);
    await expect(
      remediationStep(page).getByRole("button", {
        name: "Open a pull request to the code",
      }),
    ).toHaveCount(0);
  });

  for (const [width, theme] of [
    [390, "light"],
    [390, "dark"],
    [1280, "dark"],
  ] as Array<[number, string]>) {
    test(`at ${width}px, ${theme}: the steps and their output stay inside the step`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 1000 });
      await openRolledBackFixes(page, theme === "dark" ? "theme=dark" : "");
      await openEveryFix(page);
      const transcriptLocators: Array<Locator> = await remediationStep(page)
        .getByTestId("remediation-command-transcript")
        .all();
      const [body, ...transcriptBoxes] = await documentBoxes(page, [
        page.getByTestId("ai-card-step-remediation-body"),
        ...transcriptLocators,
      ]);

      for (const box of transcriptBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(body!.x - 1);
        expect(box.x + box.width).toBeLessThanOrEqual(
          body!.x + body!.width + 1,
        );
      }
      expect(
        await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
      ).toEqual([]);
      expect(await panelsInsideTheCard(page)).toEqual([]);
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await page.mouse.move(0, 0);
      await screenshotElement(
        remediationStep(page),
        `remediation-fix-steps-rolled-back-${width}-${theme}`,
      );
    });
  }

  test("in Persian at 390px: the steps read right to left, the commands and their output left to right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 1000 });
    await openRolledBackFixes(page, "lang=fa&dir=auto");
    await openEveryFix(page);
    const ran: Locator = remediationStep(page)
      .getByTestId("remediation-fix")
      .first();

    expect(
      await fixStep(ran, "run")
        .getByTestId("remediation-fix-step-title")
        .evaluate((element: Element): string => {
          return window.getComputedStyle(element).direction;
        }),
    ).toBe("rtl");
    expect(
      await ran
        .getByTestId("remediation-command-transcript")
        .first()
        .evaluate((element: Element): string => {
          return window.getComputedStyle(element).direction;
        }),
    ).toBe("ltr");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-fix-steps-rolled-back-fa-390",
    );
  });
});

/*
 * A ROUND OF AN AI FIX, SAID AS IT WENT (?fixes=unfinished | no-fix, issues
 * #6436 and #6487). "No safe fix found" told a reader nothing: not why, not
 * what OneUptime AI checked, not which fix was not safe, not whether anyone
 * was asked to approve one. The step reads each fix's round
 * (POST /auto-remediation/round) and says what it did. A round that stopped
 * says so, why and what to do, with Try again for whoever may change the
 * incident (POST /auto-remediation/round-try-again). A round that found no
 * safe fix says why in the AI's words, the fixes it ruled out with the
 * commands each would run and why not, the commands it checked with and how
 * each went, and that no fix ran and nobody was asked to approve one.
 */
const UNFINISHED_ROUND_FIX_ID: string = "93000000-0000-4000-8000-000000000010";
const ROUND_TIMEOUT_CAUSE: string =
  "The LLM provider did not answer within 120 seconds.";
// The fixture's refusal of the round's Try again (?fail=round-try-again).
const ROUND_LIMIT_REFUSAL: string =
  "The project reached its daily AI limit. OneUptime AI starts again at midnight UTC.";
const NO_FIX_REASON: string =
  "checkout-api's pods are healthy and the HPA has room to scale. The latency began with the 17:52 rollout, and rolling it back is not safe: that release also changed the database schema.";
// Why the fix through MCP servers found none (?fixes=mcp-no-fix, #6526).
const MCP_NO_FIX_REASON: string =
  "checkout-api already runs the 8 tasks its service allows, and every task is healthy, so scaling out is not possible and would not help.";

async function openRound(page: Page, query: string): Promise<Locator> {
  await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
  const fix: Locator = remediationStep(page).getByTestId("remediation-fix");
  await expect(fix).toHaveCount(1, { timeout: 30000 });
  await expectWhatHappenedSettled(page);

  return fix;
}

function roundPlanTitle(fix: Locator): Locator {
  return fixStep(fix, "plan").getByTestId("remediation-fix-step-title");
}

async function openRoundPlan(fix: Locator): Promise<Locator> {
  await fixStep(fix, "plan").getByTestId("remediation-fix-step-toggle").click();
  const details: Locator = fixStep(fix, "plan").getByTestId(
    "remediation-fix-step-details",
  );
  await expect(details).toBeVisible();

  return details;
}

function roundNotice(fix: Locator): Locator {
  return fixStep(fix, "plan").getByTestId("remediation-round-failure");
}

function roundTryAgain(fix: Locator): Locator {
  return roundNotice(fix).getByRole("button", { name: "Try again" });
}

test.describe("a round of an AI fix, said as it went (?fixes=unfinished | no-fix)", () => {
  test("a round that stopped says so and why - never that it found no safe fix - and opens to what to do, Try again and what it checked", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(
      page,
      "fixes=unfinished&state=ongoing",
    );
    await expect(roundPlanTitle(fix)).toHaveText(
      "Stopped before it found a fix",
      { timeout: 30000 },
    );

    expect(await stepWords(fix, "plan")).toEqual({
      title: "Stopped before it found a fix",
      summary: ROUND_TIMEOUT_CAUSE,
    });
    // Its one step says it: no status beside the fix's name repeats it.
    await expect(fix.getByTestId("remediation-fix-status")).toHaveCount(0);
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).toHaveText("Did not finish");
    // The step opens with what came of it, in one sentence (#6860).
    await expect(
      remediationStep(page).getByTestId("remediation-step-summary"),
    ).toHaveText(
      "OneUptime AI stopped before it found a fix for this incident, so nothing was changed.",
    );
    await expect(remediationStep(page)).not.toContainText("Found no safe fix");
    // What to do about it is in sight before the step opens.
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-round-try-again"),
    ).toBeVisible();

    const details: Locator = await openRoundPlan(fix);
    const notice: Locator = roundNotice(fix);
    // Open, its notice offers it, with why: one Try again, never two.
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-round-try-again"),
    ).toHaveCount(0);
    await expect(fix.getByRole("button", { name: "Try again" })).toHaveCount(1);
    await expect(
      notice.getByText("Why it stopped", { exact: true }),
    ).toBeVisible();
    await expect(
      notice.getByTestId("remediation-round-failure-cause"),
    ).toHaveText(ROUND_TIMEOUT_CAUSE);
    // The notice starts with the step's summary: the open step says it once.
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-fix-step-summary"),
    ).toHaveCount(0);
    await expect(
      notice.getByTestId("remediation-round-failure-tries"),
    ).toHaveText("OneUptime tried 3 times.");
    await expect(
      notice.getByTestId("remediation-round-failure-fix"),
    ).toContainText("Response Timeout");
    await expect(roundTryAgain(fix)).toBeEnabled();
    await expect(
      notice.getByRole("link", { name: "Open LLM Providers" }),
    ).toHaveAttribute("href", `${DASHBOARD}/settings/llm-providers`);

    // The provider's own words wait under Details.
    await notice.getByRole("button", { name: "Details" }).click();
    await expect(
      notice.getByTestId("remediation-round-failure-details"),
    ).toHaveText(
      "OpenAI API request failed: the LLM provider did not respond within 120 seconds.",
    );

    // What it checked before it stopped, and that nothing ran or was asked.
    expect(
      await details
        .getByTestId("remediation-round-check-command")
        .allTextContents(),
    ).toEqual([
      "kubectl get hpa checkout-api -n checkout",
      "kubectl top pods -n checkout -l app=checkout-api",
    ]);
    // The title says it stopped before it found a fix: the line does not.
    await expect(details.getByTestId("remediation-round-approval")).toHaveText(
      "No fix ran, and nobody was asked to approve one.",
    );

    // The sweep's note says less than the notice: it gives way.
    await expect(details).not.toContainText("the planning run failed");
    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
    ).toEqual([]);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-round-did-not-finish",
    );
  });

  test("Try again starts the round again, once, for this fix, and the step works on it", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(
      page,
      "fixes=unfinished&state=ongoing",
    );
    await expect(roundPlanTitle(fix)).toHaveText(
      "Stopped before it found a fix",
      { timeout: 30000 },
    );
    await openRoundPlan(fix);

    await roundTryAgain(fix).click();

    await expect(roundPlanTitle(fix)).toHaveText("Working out a fix…", {
      timeout: 30000,
    });
    await expect(roundNotice(fix)).toHaveCount(0);
    // The step's sentence follows the round: it works again (#6860).
    await expect(
      remediationStep(page).getByTestId("remediation-step-summary"),
    ).toHaveText("OneUptime AI is working out a fix for this incident.");
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).not.toHaveText("Did not finish");

    const started: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/auto-remediation/round-try-again",
    );
    expect(started).toHaveLength(1);
    expect(started[0]!.method).toBe("POST");
    expect(started[0]!.body).toEqual({
      suggestionId: UNFINISHED_ROUND_FIX_ID,
    });

    // Its new round is read, for the new run.
    await expect
      .poll(async (): Promise<number> => {
        return (await apiRequestsTo(page, "/auto-remediation/round")).length;
      })
      .toBeGreaterThanOrEqual(2);
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-round-tried-again",
    );
  });

  test("Try again under the folded step starts it again from the keyboard, which goes to the step that works on it", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(
      page,
      "fixes=unfinished&state=ongoing",
    );
    await expect(roundPlanTitle(fix)).toHaveText(
      "Stopped before it found a fix",
      { timeout: 30000 },
    );

    await fixStep(fix, "plan")
      .getByTestId("remediation-round-try-again")
      .focus();
    await page.keyboard.press("Enter");

    await expect(roundPlanTitle(fix)).toHaveText("Working out a fix…", {
      timeout: 30000,
    });
    expect(
      await apiRequestsTo(page, "/auto-remediation/round-try-again"),
    ).toHaveLength(1);
    // Its button went with the step: the keyboard is on the step's title.
    await expect
      .poll(async (): Promise<string> => {
        return page.evaluate((): string => {
          return document.activeElement?.textContent || "";
        });
      })
      .toContain("Working out a fix…");
    // When it started again, not when the fix was first worked out (18:04).
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-fix-step-time"),
    ).toHaveAttribute("datetime", NOW.toISOString(), { timeout: 30000 });
  });

  test("a refusal is said under the button, in the server's words, and the round reads as it was", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(
      page,
      "fixes=unfinished&state=ongoing&fail=round-try-again",
    );
    await expect(roundPlanTitle(fix)).toHaveText(
      "Stopped before it found a fix",
      { timeout: 30000 },
    );
    await openRoundPlan(fix);

    await roundTryAgain(fix).click();

    const refusal: Locator = roundNotice(fix).getByRole("alert");
    await expect(refusal).toHaveText(ROUND_LIMIT_REFUSAL);
    await expect(refusal).toHaveAttribute(
      "data-testid",
      "remediation-round-failure-try-again-error",
    );
    await expect(roundTryAgain(fix)).toBeEnabled();
    /*
     * The round reads as it was: stopped, for the same cause - which the
     * open step says once, in its notice.
     */
    expect(await stepWords(fix, "plan")).toEqual({
      title: "Stopped before it found a fix",
      summary: "",
    });
    await expect(
      roundNotice(fix).getByTestId("remediation-round-failure-cause"),
    ).toHaveText(ROUND_TIMEOUT_CAUSE);
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-round-try-again-refused",
    );
  });

  test("on a resolved incident it still says why it stopped, with no Try again", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(page, "fixes=unfinished");
    await expect(roundPlanTitle(fix)).toHaveText(
      "Stopped before it found a fix",
      { timeout: 30000 },
    );
    await openRoundPlan(fix);

    await expect(
      roundNotice(fix).getByTestId("remediation-round-failure-cause"),
    ).toHaveText(ROUND_TIMEOUT_CAUSE);
    await expect(roundTryAgain(fix)).toHaveCount(0);
    expect(
      await apiRequestsTo(page, "/auto-remediation/round-try-again"),
    ).toEqual([]);
  });

  test("a round that found no safe fix says why, each fix it ruled out with its commands and why not, what it checked and how each went, and that nobody was asked", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(page, "fixes=no-fix");
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-fix-step-summary"),
    ).toHaveText(NO_FIX_REASON, { timeout: 30000 });
    expect(await stepTitles(fix)).toEqual(["Found no safe fix"]);
    await expect(
      stepPillWords(remediationStep(page), "remediation"),
    ).toHaveText("No fix found");

    const details: Locator = await openRoundPlan(fix);

    // Why, whole, first: the open step leaves its two-line summary out.
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-fix-step-summary"),
    ).toHaveCount(0);
    await expect(details.getByTestId("remediation-round-reason")).toHaveText(
      NO_FIX_REASON,
    );
    // The answer first, then how the round got there.
    expect(
      await details.evaluate((element: Element): Array<string | null> => {
        return Array.from(element.children).map(
          (child: Element): string | null => {
            return child.getAttribute("data-testid");
          },
        );
      }),
    ).toEqual([
      "remediation-round-lead",
      "remediation-round-ruled-out",
      "remediation-round-checks",
      "remediation-round-approval",
    ]);

    /*
     * The AI's whole answer says the same why again, at length: folded
     * under the reason, one press away.
     */
    const fullReasoning: Locator = details.getByTestId(
      "remediation-round-reasoning-toggle",
    );
    await expect(details.getByTestId("remediation-fix-reasoning")).toHaveCount(
      0,
    );
    await expect(fullReasoning).toHaveText("Show full reasoning");
    await fullReasoning.click();
    await expect(details.getByTestId("remediation-fix-reasoning")).toHaveText(
      "checkout-api's pods are healthy and the HPA has room to scale. The latency began with the 17:52 rollout, and rolling it back is not safe, so OneUptime AI proposes no change.",
    );
    await expect(fullReasoning).toHaveText("Show less");
    await expect(fullReasoning).toHaveAttribute("aria-expanded", "true");
    await fullReasoning.click();
    await expect(details.getByTestId("remediation-fix-reasoning")).toHaveCount(
      0,
    );

    // The fixes it ruled out: what each would do, why not, its commands.
    const ruledOut: Locator = details.getByTestId(
      "remediation-round-ruled-out-fix",
    );
    expect(
      await ruledOut
        .getByTestId("remediation-round-ruled-out-what")
        .allTextContents(),
    ).toEqual([
      "Roll checkout-api back to the revision before the 17:52 rollout",
      "Restart checkout-api's pods",
      "Scale checkout-api out to 6 replicas",
    ]);
    await expect(
      ruledOut.first().getByTestId("remediation-round-ruled-out-why"),
    ).toHaveText(
      "Not safe: the 17:52 release ran a database migration, and the revision before it does not read the new schema.",
    );
    expect(
      await details
        .getByTestId("remediation-round-ruled-out-command")
        .allTextContents(),
    ).toEqual([
      "kubectl rollout undo deployment/checkout-api -n checkout",
      "kubectl rollout restart deployment/checkout-api -n checkout",
      "kubectl scale deployment/checkout-api -n checkout --replicas=6",
    ]);

    // What it checked, in order, each with how it went.
    const checks: Locator = details.getByTestId("remediation-round-check");
    expect(
      await checks.evaluateAll((elements: Array<Element>): Array<string> => {
        return elements.map((element: Element): string => {
          return `${element.getAttribute("data-status")}: ${
            element
              .querySelector("[data-testid='remediation-round-check-mark']")
              ?.getAttribute("aria-label") || ""
          }`;
        });
      }),
    ).toEqual(["ran: Ran", "ran: Ran", "ran: Ran", "failed: Failed"]);
    expect(
      await details
        .getByTestId("remediation-round-check-command")
        .allTextContents(),
    ).toEqual([
      "kubectl get hpa checkout-api -n checkout",
      "kubectl top pods -n checkout -l app=checkout-api",
      "kubectl rollout history deployment/checkout-api -n checkout",
      "kubectl get events -n checkout --field-selector type=Warning",
    ]);
    await expect(
      checks.last().getByTestId("remediation-round-check-error"),
    ).toContainText("Error from server (Forbidden)");
    await expect(
      details.getByTestId("remediation-round-other-checks"),
    ).toHaveText("It also queried the project's telemetry 4 times.");

    // Nobody was asked: it proposed nothing. And nothing to try again.
    await expect(details.getByTestId("remediation-round-approval")).toHaveText(
      "No fix ran, and nobody was asked to approve one: OneUptime AI asks for approval only when it proposes a fix.",
    );
    await expect(details.getByTestId("remediation-round-failure")).toHaveCount(
      0,
    );
    await expect(
      details.getByRole("button", { name: "Try again" }),
    ).toHaveCount(0);

    expect(
      await pillsIn(page.getByTestId("ai-card-step-remediation-body")),
    ).toEqual([]);
    expect(await panelsInsideTheCard(page)).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-round-no-safe-fix",
    );
  });

  /*
   * #6526: a fix through MCP servers checks the systems behind the signal
   * with the tools its servers mark as only reading. What it checked lists
   * each one as a command is listed - the server and the tool, why, when
   * and how it went - and never what it called it with.
   */
  test("a fix through MCP servers that found no safe fix lists what it read on them, and how each read went", async ({
    page,
  }: {
    page: Page;
  }) => {
    const fix: Locator = await openRound(page, "fixes=mcp-no-fix");
    await expect(
      fixStep(fix, "plan").getByTestId("remediation-fix-step-summary"),
    ).toHaveText(MCP_NO_FIX_REASON, { timeout: 30000 });
    expect(await stepTitles(fix)).toEqual(["Found no safe fix"]);

    const details: Locator = await openRoundPlan(fix);
    const checks: Locator = details.getByTestId("remediation-round-check");

    await expect(checks).toHaveCount(3);
    expect(
      await details
        .getByTestId("remediation-round-check-mcp")
        .allTextContents(),
    ).toEqual([
      "AWS · ecs_describe_services",
      "AWS · cloudwatch_get_metric_data",
      "AWS · logs_filter_log_events",
    ]);
    expect(
      await checks.evaluateAll((elements: Array<Element>): Array<string> => {
        return elements.map((element: Element): string => {
          return `${element.getAttribute("data-status")}: ${
            element
              .querySelector("[data-testid='remediation-round-check-mark']")
              ?.getAttribute("aria-label") || ""
          }`;
        });
      }),
    ).toEqual(["ran: Ran", "ran: Ran", "failed: Failed"]);
    // A read names its server's tool, never a command.
    await expect(
      details.getByTestId("remediation-round-check-command"),
    ).toHaveCount(0);
    await expect(
      checks.first().getByTestId("remediation-round-check-tool"),
    ).toHaveAttribute("dir", "ltr");
    await expect(
      checks.first().getByTestId("remediation-round-check-why"),
    ).toHaveText("See how many tasks checkout-api runs, and its most.");
    await expect(
      checks.first().getByTestId("remediation-round-check-time"),
    ).toHaveAttribute("dateTime", "2026-09-14T18:04:38.000Z");
    await expect(
      checks.last().getByTestId("remediation-round-check-error"),
    ).toHaveText("ThrottlingException: Rate exceeded");
    await expect(
      details.getByTestId("remediation-round-other-checks"),
    ).toHaveText("It also queried the project's telemetry 2 times.");

    // The change it considered and ruled out, with why not.
    await expect(
      details.getByTestId("remediation-round-ruled-out-what"),
    ).toHaveText(["Scale the ECS service checkout-api out to 12 tasks"]);
    await expect(
      details.getByTestId("remediation-round-ruled-out-command"),
    ).toHaveCount(0);
    await expect(details.getByTestId("remediation-round-approval")).toHaveText(
      "No fix ran, and nobody was asked to approve one: OneUptime AI asks for approval only when it proposes a fix.",
    );

    expect(await panelsInsideTheCard(page)).toEqual([]);
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-round-mcp-no-safe-fix",
    );
  });

  for (const [width, theme] of [
    [390, "light"],
    [1280, "dark"],
  ] as const) {
    test(`a round that found no safe fix, opened, at ${width}px (${theme}): nothing reaches past the step`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 1000 });
      const fix: Locator = await openRound(
        page,
        theme === "dark" ? "fixes=no-fix&theme=dark" : "fixes=no-fix",
      );
      await expect(
        fixStep(fix, "plan").getByTestId("remediation-fix-step-summary"),
      ).toHaveText(NO_FIX_REASON, { timeout: 30000 });
      const details: Locator = await openRoundPlan(fix);
      const lineLocators: Array<Locator> = await details
        .locator(
          "[data-testid='remediation-round-ruled-out-command'], [data-testid='remediation-round-check-command'], [data-testid='remediation-round-check-error']",
        )
        .all();
      const [body, ...lineBoxes] = await documentBoxes(page, [
        page.getByTestId("ai-card-step-remediation-body"),
        ...lineLocators,
      ]);

      for (const box of lineBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(body!.x - 1);
        expect(box.x + box.width).toBeLessThanOrEqual(
          body!.x + body!.width + 1,
        );
      }
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await page.mouse.move(0, 0);
      await screenshotElement(
        remediationStep(page),
        `remediation-round-no-safe-fix-${width}-${theme}`,
      );
    });
  }

  /*
   * #6526: a read names its server and its tool on one line, which wraps
   * inside the step on a phone rather than pushing the page sideways.
   */
  for (const [width, theme] of [
    [390, "light"],
    [1280, "dark"],
  ] as const) {
    test(`a fix through MCP servers that found no safe fix, opened, at ${width}px (${theme}): its reads stay inside the step`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width, height: 1000 });
      const fix: Locator = await openRound(
        page,
        theme === "dark" ? "fixes=mcp-no-fix&theme=dark" : "fixes=mcp-no-fix",
      );
      await expect(
        fixStep(fix, "plan").getByTestId("remediation-fix-step-summary"),
      ).toHaveText(MCP_NO_FIX_REASON, { timeout: 30000 });
      const details: Locator = await openRoundPlan(fix);
      const lines: Array<Locator> = await details
        .locator(
          "[data-testid='remediation-round-check-mcp'], [data-testid='remediation-round-check-why'], [data-testid='remediation-round-check-error']",
        )
        .all();

      expect(lines.length).toBe(7);

      const [body, ...lineBoxes] = await documentBoxes(page, [
        page.getByTestId("ai-card-step-remediation-body"),
        ...lines,
      ]);

      for (const box of lineBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(body!.x - 1);
        expect(box.x + box.width).toBeLessThanOrEqual(
          body!.x + body!.width + 1,
        );
      }
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      await page.mouse.move(0, 0);
      await screenshotElement(
        remediationStep(page),
        `remediation-round-mcp-no-safe-fix-${width}-${theme}`,
      );
    });
  }

  test("in Persian at 390px: the words read right to left, the commands left to right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 1000 });
    const fix: Locator = await openRound(
      page,
      "fixes=unfinished&state=ongoing&lang=fa&dir=auto",
    );
    // Its round is read: the plan step says it stopped.
    await expect(fixStep(fix, "plan")).toHaveAttribute("data-tone", "failed", {
      timeout: 30000,
    });
    const details: Locator = await openRoundPlan(fix);

    expect(
      await details
        .getByTestId("remediation-round-approval")
        .evaluate((element: Element): string => {
          return window.getComputedStyle(element).direction;
        }),
    ).toBe("rtl");
    expect(
      await details
        .getByTestId("remediation-round-check-command")
        .first()
        .evaluate((element: Element): string => {
          return window.getComputedStyle(element).direction;
        }),
    ).toBe("ltr");
    await expect(
      details.getByTestId("remediation-round-approval"),
    ).not.toHaveText("No fix ran, and nobody was asked to approve one.");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-round-did-not-finish-fa-390",
    );
  });
});

/*
 * The verdict at the end of an opened report, on the narrowest phone: its
 * two answers share the row, half each. Side by side at their own width,
 * they reached 2px past a 320px card.
 */
test("the report's verdict fits a 320px phone: its two answers share the row, inside the card", async ({
  page,
}: {
  page: Page;
}) => {
  await page.setViewportSize({ width: 320, height: 900 });
  await openTwoSteps(
    page,
    "state=created&fixing=off&switches=on",
    "Needs attention",
  );
  await showFullReport(page);

  const group: Locator = investigationStep(page).getByRole("group", {
    name: VERDICT_QUESTION,
  });
  await expect(group).toBeVisible();
  const [groupBox, cardBox] = (await documentBoxes(page, [
    group,
    investigationCard(page),
  ])) as [Box, Box];
  expect(groupBox.x).toBeGreaterThanOrEqual(cardBox.x);
  expect(groupBox.x + groupBox.width).toBeLessThanOrEqual(
    cardBox.x + cardBox.width - 8,
  );

  const answers: Array<Box> = await Promise.all(
    ["Confirmed", "Rejected"].map((name: string): Promise<Box> => {
      return documentBox(group.getByRole("button", { name }));
    }),
  );
  // Half each, on one line.
  expect(Math.abs(answers[0]!.width - answers[1]!.width)).toBeLessThanOrEqual(
    2,
  );
  expect(Math.abs(answers[0]!.y - answers[1]!.y)).toBeLessThanOrEqual(1);
  for (const name of ["Confirmed", "Rejected"]) {
    expect(await isOverflowing(group.getByRole("button", { name }))).toBe(
      false,
    );
  }
  await expectNoSidewaysScroll(page, { tolerance: 1 });
});

/*
 * ---------------------------------------------------------------------------
 * #5519's follow-ups (part 1): what an investigation says it hurts, first;
 * how a runbook went before, over its Approve & Run; where a fix was
 * approved; Dismiss fix, the step's own words, which asks what approving
 * asks; a dry run's time in the reader's language; and an App Platforms
 * environment named as one in the run's activity. Kept to five page loads:
 * Event Overview's halves are near their groups' time. #5715's follow-ups
 * add three: the impact's short numbers on the folded step at 1280px, and
 * the marks right after citation chips and record pills on an English and
 * a German phone (the Persian phone's test reads both on its own load).
 * ---------------------------------------------------------------------------
 */

// The Dashboard's words in a language, as the page draws them.
async function dashboardWords(
  language: string,
): Promise<Record<string, string>> {
  return JSON.parse(
    await fs.readFile(
      path.resolve(
        __dirname,
        "../../App/FeatureSet/Dashboard/src/Locales",
        `${language}.json`,
      ),
      "utf8",
    ),
  ) as Record<string, string>;
}

// A template's words with its values set in.
function filledIn(template: string, values: Record<string, string>): string {
  let text: string = template;
  for (const name of Object.keys(values)) {
    text = text.split(`{{${name}}}`).join(values[name]!);
  }
  return text;
}

// An element's words as read, without the marks that set a name apart.
async function readWords(locator: Locator): Promise<string> {
  return ((await locator.textContent()) || "")
    .replace(/[⁦-⁩]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

const DRY_RUN_WOULD_RUN: string =
  "Dry run {{time}}: this change would run. Nothing was changed.";

// Each element's data-aspect, in order: what each impact line is about.
function aspectsOf(elements: Array<Element>): Array<string | null> {
  return elements.map((element: Element): string | null => {
    return element.getAttribute("data-aspect");
  });
}

// Each impact line's mark as drawn: the outlines of its first svg.
function markShapesOf(elements: Array<Element>): Array<string> {
  return elements.map((element: Element): string => {
    const mark: SVGElement | null = element.querySelector("svg");
    return Array.from(mark ? mark.querySelectorAll("path") : [])
      .map((shape: Element): string => {
        return shape.getAttribute("d") || "";
      })
      .join(" ");
  });
}

/*
 * A citation chip or a record's pill - or a run of chips written one right
 * after another - and the marks right after it, as InlineReferences groups
 * them (markdown-reference-group): its words - "C7.", "#1017," or
 * "C2+C3+C6." - and where its parts are drawn against each other.
 */
interface ReferenceGroupReading {
  words: string;
  // Every chip of a run on one line.
  isRunOnOneLine: boolean;
  // The marks' middle within the line the last reference ends on.
  isOnItsLine: boolean;
  // The marks after the last reference, in its line's reading direction.
  isAfterIt: boolean;
}

function readReferenceGroups(
  groups: Array<Element>,
): Array<ReferenceGroupReading> {
  return groups.map((group: Element): ReferenceGroupReading => {
    const references: Array<Element> = Array.from(group.children);
    const last: Element = references[references.length - 1]!;
    const marks: ChildNode | null =
      group.lastChild && group.lastChild.nodeType === Node.TEXT_NODE
        ? group.lastChild
        : null;
    const firstTop: number = references[0]!.getClientRects()[0]!.top;
    const isRunOnOneLine: boolean = references.every(
      (reference: Element): boolean => {
        return Math.abs(reference.getClientRects()[0]!.top - firstTop) < 4;
      },
    );
    const words: string = `${references
      .map((reference: Element): string => {
        return (reference.textContent || "").trim();
      })
      .join("+")}${marks ? marks.textContent || "" : ""}`;

    if (!marks) {
      return { words, isRunOnOneLine, isOnItsLine: true, isAfterIt: true };
    }

    const range: Range = document.createRange();
    range.selectNodeContents(marks);
    const markBox: DOMRect = range.getBoundingClientRect();
    const referenceLines: DOMRectList = last.getClientRects();
    const referenceBox: DOMRect = referenceLines[referenceLines.length - 1]!;
    const middle: number = markBox.top + markBox.height / 2;
    const isRightToLeft: boolean =
      window.getComputedStyle(group).direction === "rtl";

    return {
      words,
      isRunOnOneLine,
      isOnItsLine: middle > referenceBox.top && middle < referenceBox.bottom,
      isAfterIt: isRightToLeft
        ? markBox.right <= referenceBox.left + 1
        : markBox.left >= referenceBox.right - 1,
    };
  });
}

/*
 * The chips and pills with a mark right after them in Incident #1042's
 * opened report (?impact=on), in order: its Summary's, its Impact
 * section's, its root cause's and its next steps'. Chips written one right
 * after another are one group: "[C2][C3][C6]." and "[C6][C9].".
 */
const REPORT_REFERENCE_GROUPS: ReadonlyArray<string> = [
  "C2+C3+C6.",
  "#1017,",
  "C1.",
  "C7.",
  "C6+C9.",
  "C2.",
  "C3.",
  "C6,",
  "C2.",
  "C7.",
  "C8.",
  "#1017,",
  "C1.",
  "#1017,",
];

// Phone widths around 390px, where the report's lines end at other words.
const PHONE_WIDTHS_AROUND_390: ReadonlyArray<number> = [
  342, 350, 358, 366, 374, 382, 388, 398, 406, 414, 422, 430,
];

function referenceGroups(page: Page): Locator {
  return investigationStep(page).getByTestId("markdown-reference-group");
}

// The paragraph or list item a reference group sits in.
function referenceGroupBlock(page: Page, index: number): Locator {
  return referenceGroups(page)
    .nth(index)
    .locator("xpath=ancestor::*[self::p or self::li][1]");
}

/*
 * Every citation chip and record pill in the opened report keeps the mark
 * right after it on its line, after it, and every run of chips stays on one
 * line - at 390px and at the phone widths around it. And the control: with
 * the groups' nowrap taken off, a mark or a run's next chip at one of those
 * widths starts a line of its own, so they are widths where the group
 * matters. Returns the groups the control found apart at 390px, the page
 * left at 390px.
 */
async function expectMarksBesideTheirReferences(
  page: Page,
): Promise<Array<number>> {
  const groups: Locator = referenceGroups(page);
  await expect(groups).toHaveCount(REPORT_REFERENCE_GROUPS.length);
  let apartAt390: Array<number> = [];
  let apartAnywhere: number = 0;

  for (const width of [390, ...PHONE_WIDTHS_AROUND_390]) {
    await page.setViewportSize({ width, height: 844 });
    const built: Array<ReferenceGroupReading> =
      await groups.evaluateAll(readReferenceGroups);
    expect(
      built.map((group: ReferenceGroupReading): string => {
        return group.words;
      }),
    ).toEqual(REPORT_REFERENCE_GROUPS);
    for (const group of built) {
      expect(
        group.isRunOnOneLine,
        `${group.words} at ${width}px: its chips on one line`,
      ).toBe(true);
      expect(
        group.isOnItsLine,
        `${group.words} at ${width}px: its mark on its line`,
      ).toBe(true);
      expect(
        group.isAfterIt,
        `${group.words} at ${width}px: its mark after it`,
      ).toBe(true);
    }

    const control: Awaited<ReturnType<Page["addStyleTag"]>> =
      await page.addStyleTag({
        content:
          "[data-testid='markdown-reference-group'] { white-space: normal !important; }",
      });
    const unbound: Array<ReferenceGroupReading> =
      await groups.evaluateAll(readReferenceGroups);
    await control.evaluate((element: Element): void => {
      element.remove();
    });
    const apart: Array<number> = [];
    unbound.forEach((group: ReferenceGroupReading, index: number): void => {
      if (!group.isOnItsLine || !group.isRunOnOneLine) {
        apart.push(index);
      }
    });
    apartAnywhere += apart.length;
    if (width === 390) {
      apartAt390 = apart;
    }
  }

  await page.setViewportSize({ width: 390, height: 844 });
  expect(
    apartAnywhere,
    "without the group, a mark or a run's chip at one of these widths starts a line of its own",
  ).toBeGreaterThan(0);
  return apartAt390;
}

test.describe("what an investigation says it hurts, first (?impact=on)", () => {
  function impactSection(page: Page): Locator {
    return investigationStep(page).getByTestId("investigation-report-impact");
  }

  async function openImpact(page: Page, query: string): Promise<Locator> {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
    await showFullReport(page);

    const section: Locator = impactSection(page);
    await expect(section).toBeVisible({ timeout: 30000 });
    return section;
  }

  // Each line's mark, then its bold label: the line's first words.
  async function markAndLabel(
    page: Page,
    line: Locator,
  ): Promise<{ mark: Box; label: Box }> {
    const [mark, label]: Array<Box> = await documentBoxes(page, [
      line.locator("svg").first(),
      line.locator("strong").first(),
    ]);
    return { mark: mark!, label: label! };
  }

  test("at 1280px: right under the summary, before the root cause - the users, the services and the SLOs, a line each with its mark and how it was worked out, cited", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const section: Locator = await openImpact(page, "impact=on");

    await expect(section.getByRole("heading", { level: 3 })).toHaveText(
      "Impact",
    );
    const lines: Locator = section.getByTestId("investigation-impact-line");
    await expect(lines).toHaveCount(3);
    expect(
      await lines.evaluateAll(
        (elements: Array<Element>): Array<string | null> => {
          return elements.map((element: Element): string | null => {
            return element.getAttribute("data-aspect");
          });
        },
      ),
    ).toEqual(["Users", "Services", "Slos"]);
    await expect(lines.nth(0)).toContainText(
      "Users: about 1,240 of 9,800 checkout requests took over 2 s or failed between 17:58 and 18:11 UTC",
    );
    await expect(lines.nth(1)).toContainText(
      "Services: checkout-api, and the storefront, which calls it for every checkout",
    );
    await expect(lines.nth(2)).toContainText(
      "SLOs: Checkout latency is At Risk",
    );
    // How the count was worked out is cited: it opens its evidence.
    await expect(
      lines.nth(0).getByRole("button", { name: /^Citation C7:/ }),
    ).toBeVisible();

    // A mark before each line's label, level with its first line.
    for (let index: number = 0; index < 3; index++) {
      const { mark, label } = await markAndLabel(page, lines.nth(index));
      expect(mark.x + mark.width).toBeLessThanOrEqual(label.x);
      expect(Math.abs(centreOf(mark) - centreOf(label))).toBeLessThanOrEqual(3);
    }

    // Said first: right under the summary, before the root cause.
    const headings: Array<string> = await investigationStep(page)
      .getByRole("heading", { level: 3 })
      .allTextContents();
    expect(headings.indexOf("Impact")).toBe(headings.indexOf("Summary") + 1);
    expect(headings.indexOf("Most likely root cause")).toBeGreaterThan(
      headings.indexOf("Impact"),
    );

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(section, "investigation-impact-1280");
  });

  test("folded, at 1280px: under the summary, the short numbers its run recorded - 1,240 requests, 2 services, 1 of 2 SLOs affected - each with the full report's mark for it; opened, the report's Impact section says it in full instead, and every run of citations stays on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", "impact=on");

    const summary: Locator = foldedReportSummary(page);
    await expect(summary).toHaveText(INCIDENT_TLDR, { timeout: 30000 });
    await expect(reportToggle(page)).toHaveAttribute("aria-expanded", "false");

    // A list a screen reader names as the report names the section.
    const list: Locator = investigationStep(page).getByRole("list", {
      name: "Impact",
      exact: true,
    });
    await expect(list).toBeVisible();
    await expect(list).toHaveAttribute(
      "data-testid",
      "investigation-folded-impact",
    );
    const lines: Locator = list.getByTestId("investigation-folded-impact-line");
    await expect(lines).toHaveText([
      "1,240 requests affected",
      "2 services affected",
      "1 of 2 SLOs affected",
    ]);
    expect(await lines.evaluateAll(aspectsOf)).toEqual([
      "Users",
      "Services",
      "Slos",
    ]);

    // Under the summary, from its left edge; one line each, inside the step.
    const [stepBox, summaryBox, listBox, ...lineBoxes]: Array<Box> =
      await documentBoxes(page, [
        investigationStep(page),
        summary,
        list,
        lines.nth(0),
        lines.nth(1),
        lines.nth(2),
      ]);
    expect(listBox!.y).toBeGreaterThanOrEqual(
      summaryBox!.y + summaryBox!.height,
    );
    expect(Math.abs(listBox!.x - summaryBox!.x)).toBeLessThanOrEqual(1);
    for (const lineBox of lineBoxes) {
      expect(lineBox.height).toBeLessThanOrEqual(25);
      expect(lineBox.x).toBeGreaterThanOrEqual(stepBox!.x);
      expect(lineBox.x + lineBox.width).toBeLessThanOrEqual(
        stepBox!.x + stepBox!.width + 1,
      );
    }
    // Side by side while they fit: the services beside the requests.
    expect(
      Math.abs(centreOf(lineBoxes[1]!) - centreOf(lineBoxes[0]!)),
    ).toBeLessThanOrEqual(1);
    expect(lineBoxes[1]!.x).toBeGreaterThanOrEqual(
      lineBoxes[0]!.x + lineBoxes[0]!.width + 16,
    );

    // Each mark before its words, level with them.
    for (let index: number = 0; index < 3; index++) {
      const [mark, words]: Array<Box> = await documentBoxes(page, [
        lines.nth(index).locator("svg").first(),
        lines.nth(index).getByTestId("investigation-folded-impact-words"),
      ]);
      expect(mark!.x + mark!.width).toBeLessThanOrEqual(words!.x);
      expect(Math.abs(centreOf(mark!) - centreOf(words!))).toBeLessThanOrEqual(
        2,
      );
    }
    const foldedMarks: Array<string> = await lines.evaluateAll(markShapesOf);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotBetween(
      page,
      summary,
      list,
      "investigation-folded-impact-1280",
    );

    /*
     * Opened, the report's Impact section says it in full, a line each with
     * the same marks, and the short numbers go.
     */
    await showFullReport(page);
    const section: Locator = impactSection(page);
    await expect(section).toBeVisible({ timeout: 30000 });
    await expect(foldedImpact(page)).toHaveCount(0);
    expect(foldedMarks.every(Boolean)).toBe(true);
    expect(
      await section
        .getByTestId("investigation-impact-line")
        .evaluateAll(markShapesOf),
    ).toEqual(foldedMarks);

    /*
     * At 1280px too, every run of chips stays on one line with the mark
     * after it: the Summary's "[C2][C3][C6]." read "C2" at the end of a line
     * and "C3 C6." at the start of the next.
     */
    await expect(referenceGroups(page)).toHaveCount(
      REPORT_REFERENCE_GROUPS.length,
    );
    const groups: Array<ReferenceGroupReading> =
      await referenceGroups(page).evaluateAll(readReferenceGroups);
    expect(
      groups.map((group: ReferenceGroupReading): string => {
        return group.words;
      }),
    ).toEqual(REPORT_REFERENCE_GROUPS);
    for (const group of groups) {
      expect(group.isRunOnOneLine, `${group.words}: one line`).toBe(true);
      expect(group.isOnItsLine, `${group.words}: its mark beside it`).toBe(
        true,
      );
    }
  });

  test("at 390px, in English and in German: every citation chip and record pill in the opened report keeps the mark right after it on its line - at the phone widths around it too", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["en", "de"]) {
      const words: Record<string, string> = await dashboardWords(language);
      await page.setViewportSize({ width: 390, height: 844 });
      await openImpact(page, `impact=on&lang=${language}`);
      // The page in the language: the step's own title.
      await expect(
        investigationStep(page).getByRole("heading", { level: 3 }).first(),
      ).toHaveText(words["Investigation"] || "Investigation");

      const apart: Array<number> = await expectMarksBesideTheirReferences(page);
      await expectNoSidewaysScroll(page, { tolerance: 1 });
      // Where a mark would have started a line of its own, as it is drawn.
      await screenshotElement(
        apart.length > 0
          ? referenceGroupBlock(page, apart[0]!)
          : impactSection(page),
        `investigation-marks-beside-references-390-${language}`,
      );
    }
  });

  test("on a Persian phone in dark: folded, its numbers in Persian's words and digits, each mark where a Persian line starts; opened, each English line reads left to right, its mark at its left, inside the card, every chip and pill with the mark after it on its line - and a cloud fix's dry run says when in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const persian: Record<string, string> = await dashboardWords("fa");
    await openOnTab(
      page,
      INCIDENT_PATH,
      "telemetry-ai",
      "impact=on&cloudfix=would-run&lang=fa&dir=auto&theme=dark",
    );

    /*
     * Folded: the numbers the run recorded, in Persian's words and digits,
     * each mark at its line's right, where Persian starts it - one line
     * each, inside the card.
     */
    const folded: Locator = foldedImpact(page);
    await expect(folded).toBeVisible({ timeout: 30000 });
    await expect(folded).toHaveAttribute("aria-label", persian["Impact"]!);
    const foldedLines: Locator = folded.getByTestId(
      "investigation-folded-impact-line",
    );
    await expect(foldedLines).toHaveCount(3);
    const foldedWords: Array<string> = [];
    for (let index: number = 0; index < 3; index++) {
      foldedWords.push(await readWords(foldedLines.nth(index)));
    }
    expect(foldedWords).toEqual([
      filledIn(persian["{{count}} requests affected"]!, { count: "۱٬۲۴۰" }),
      filledIn(persian["{{count}} services affected"]!, { count: "۲" }),
      filledIn(persian["{{affected}} of {{count}} SLOs affected"]!, {
        affected: "۱",
        count: "۲",
      }),
    ]);
    for (let index: number = 0; index < 3; index++) {
      const line: Locator = foldedLines.nth(index);
      const [stepBox, lineBox, mark, words]: Array<Box> = await documentBoxes(
        page,
        [
          investigationStep(page),
          line,
          line.locator("svg").first(),
          line.getByTestId("investigation-folded-impact-words"),
        ],
      );
      expect(mark!.x).toBeGreaterThanOrEqual(words!.x + words!.width - 1);
      expect(Math.abs(centreOf(mark!) - centreOf(words!))).toBeLessThanOrEqual(
        2,
      );
      expect(lineBox!.height).toBeLessThanOrEqual(25);
      expect(lineBox!.x).toBeGreaterThanOrEqual(stepBox!.x);
      expect(lineBox!.x + lineBox!.width).toBeLessThanOrEqual(
        stepBox!.x + stepBox!.width + 1,
      );
    }
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotBetween(
      page,
      foldedReportSummary(page),
      folded,
      "investigation-folded-impact-390-fa-dark",
    );

    // Opened: the report's Impact section, in the AI's own words.
    await showFullReport(page);
    const section: Locator = impactSection(page);
    await expect(section).toBeVisible({ timeout: 30000 });
    await expect(folded).toHaveCount(0);

    const lines: Locator = section.getByTestId("investigation-impact-line");
    await expect(lines).toHaveCount(3);
    for (let index: number = 0; index < 3; index++) {
      await expect(lines.nth(index)).toHaveAttribute("dir", "ltr");
      const { mark, label } = await markAndLabel(page, lines.nth(index));
      expect(mark.x).toBeLessThan(label.x);
    }

    const [stepBox, sectionBox]: Array<Box> = await documentBoxes(page, [
      investigationStep(page),
      section,
    ]);
    expect(sectionBox!.x).toBeGreaterThanOrEqual(stepBox!.x);
    expect(sectionBox!.x + sectionBox!.width).toBeLessThanOrEqual(
      stepBox!.x + stepBox!.width + 1,
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshotElement(section, "investigation-impact-390-fa-dark");

    // Every chip and pill keeps the mark right after it on its line.
    const apart: Array<number> = await expectMarksBesideTheirReferences(page);
    if (apart.length > 0) {
      await screenshotElement(
        referenceGroupBlock(page, apart[0]!),
        "investigation-marks-beside-references-390-fa-dark",
      );
    }

    // Dry-run two minutes ago: Persian's words, in its own digits.
    await openEveryFix(page);
    const headline: Locator = remediationStep(page).getByTestId(
      "remediation-dry-run-headline",
    );
    await expect
      .poll(() => {
        return readWords(headline);
      })
      .toBe(filledIn(persian[DRY_RUN_WOULD_RUN]!, { time: "۲ دقیقه پیش" }));
  });
});

test.describe("a runbook's record, where a fix was approved, and Dismiss fix (?fixes=runbook)", () => {
  const RUNBOOK_PROPOSAL_ID: string = uuid("93000000", 8);
  const DISMISS_REFUSED: string =
    "You do not have permission to dismiss this fix. Dismissing a fix needs the same permission as approving one: starting runbook executions in this project.";

  // The runbook that waits: "Restart checkout-api pods".
  function runbookFix(page: Page): Locator {
    return remediationStep(page)
      .getByTestId("remediation-fix")
      .filter({ hasText: "Restart checkout-api pods" });
  }

  // The kubectl fix on prod-eu-west-1 Maya Chen approved in Slack.
  function slackApprovedFix(page: Page): Locator {
    return remediationStep(page)
      .getByTestId("remediation-fix")
      .filter({ hasText: "prod-eu-west-1" });
  }

  function approvalTitle(fix: Locator): Locator {
    return fix
      .locator("[data-testid='remediation-fix-step'][data-step='approval']")
      .getByTestId("remediation-fix-step-title");
  }

  async function openRunbookFixes(page: Page, query: string): Promise<void> {
    await openOnTab(page, INCIDENT_PATH, "telemetry-ai", query);
    await expect(
      runbookFix(page).getByTestId("remediation-runbook-track-record"),
    ).toBeVisible({ timeout: 30000 });
  }

  test("at 1280px: the runbook says how it went before, over Approve & Run; the fix approved in Slack says so; Dismiss fix dismisses the runbook", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openRunbookFixes(page, "fixes=runbook");

    const runbook: Locator = runbookFix(page);
    const record: Locator = runbook.getByTestId(
      "remediation-runbook-track-record",
    );
    await expect(
      record.getByTestId("remediation-command-track-record"),
    ).toHaveAttribute("data-tone", "Mixed");
    await expect(
      record.getByTestId("remediation-command-track-record-text"),
    ).toHaveText("Worked 2 of the 3 times it ran here before");

    // The incidents it ran for, each a link to its page; the one it did not fix in red.
    const runs: Locator = record.getByTestId("remediation-track-record-run");
    await expect(runs).toHaveText(["#1036", "#1029", "#1017"]);
    expect(
      await runs.evaluateAll((elements: Array<Element>): Array<string> => {
        return elements.map((element: Element): string => {
          return element.getAttribute("href") || "";
        });
      }),
    ).toEqual([incidentPath(1036), incidentPath(1029), incidentPath(1017)]);
    await expect(runs.nth(1)).toHaveAttribute("title", "Didn't work here");

    // Over what approving does, which is right over Approve & Run.
    const [recordBox, noteBox, approveBox]: Array<Box> = await documentBoxes(
      page,
      [
        record,
        runbook.getByTestId("remediation-approval-note"),
        runbook.getByTestId("remediation-approve-button"),
      ],
    );
    expect(recordBox!.y + recordBox!.height).toBeLessThanOrEqual(noteBox!.y);
    expect(noteBox!.y + noteBox!.height).toBeLessThanOrEqual(approveBox!.y);

    // Where the other fix was approved, beside who approved it.
    await expect
      .poll(() => {
        return readWords(approvalTitle(slackApprovedFix(page)));
      })
      .toBe("Approved by Maya Chen in Slack");

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-runbook-track-record-1280",
    );

    // Dismiss fix: a fix is dismissed, never hidden.
    const dismiss: Locator = runbook.getByTestId("remediation-dismiss-button");
    await expect(dismiss).toHaveText("Dismiss fix");
    await dismiss.click();

    await expect(runbook.getByTestId("remediation-fix-status")).toHaveText(
      "Dismissed",
      { timeout: 30000 },
    );
    const posts: Array<RecordedApiRequest> = await apiRequestsTo(
      page,
      "/auto-remediation/dismiss",
    );
    expect(posts).toHaveLength(1);
    expect(posts[0]!.method).toBe("POST");
    expect(posts[0]!.body).toEqual({ suggestionId: RUNBOOK_PROPOSAL_ID });
    // Decided: how it went before is no longer what anyone weighs.
    await expect(record).toHaveCount(0);
  });

  /*
   * The reader who reads fixes and may not act on them: a Project Member
   * whose team blocks Create Runbook Execution (a Viewer reads no fixes at
   * all - AutoRemediationSuggestion is read by Project Owners, Admins and
   * Members).
   */
  test("a member whose team blocks runbook runs, on a phone: no Review and approve, Approve & Run, Dry run or Dismiss fix - a quiet line in their place says who may and names the block, and each fix needs approval, never theirs (?role=runbook-blocked)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openRunbookFixes(
      page,
      "fixes=runbook&cloudfix=would-run&role=runbook-blocked",
    );

    // No button the server would refuse them: none of the four, anywhere.
    const step: Locator = remediationStep(page);
    for (const testId of [
      "remediation-fix-details-toggle",
      "remediation-approve-button",
      "remediation-dry-run-button",
      "remediation-dismiss-button",
    ]) {
      await expect(step.getByTestId(testId)).toHaveCount(0);
    }

    /*
     * In their place, under each fix that waits - the cloud fix and the
     * runbook - who may act, and what would let them.
     */
    const whoMayAct: string =
      "Only someone who may start runbook executions can approve or dismiss this fix. A team you are on blocks Create Runbook Execution.";
    const lines: Locator = step.getByTestId("remediation-fix-who-may-act");
    await expect(lines).toHaveText([whoMayAct, whoMayAct]);
    // Approved in Slack: nothing to decide, nothing said.
    await expect(
      slackApprovedFix(page).getByTestId("remediation-fix-who-may-act"),
    ).toHaveCount(0);

    // A fix needs approval - never theirs - on the pill and on each fix.
    await expect(stepPillWords(step, "remediation")).toHaveText(
      "Needs approval",
    );
    await expect(approvalTitle(runbookFix(page))).toHaveText("Needs approval");
    await expect(step).not.toContainText("Needs your approval");

    // The runbook's record still reads; its plan still opens on its own line.
    const runbook: Locator = runbookFix(page);
    await expect(
      runbook.getByTestId("remediation-runbook-track-record"),
    ).toBeVisible();

    // The lock beside the line's first line, the words wrapping inside the card.
    const line: Locator = runbook.getByTestId("remediation-fix-who-may-act");
    const [stepBox, mark, words]: Array<Box> = await documentBoxes(page, [
      step,
      line.locator("svg").first(),
      line.getByTestId("remediation-fix-who-may-act-words"),
    ]);
    expect(mark!.x + mark!.width).toBeLessThanOrEqual(words!.x);
    // text-xs on leading-5: its first line is 20px high.
    expect(Math.abs(centreOf(mark!) - (words!.y + 10))).toBeLessThanOrEqual(2);
    expect(words!.height).toBeGreaterThan(20);
    expect(words!.x + words!.width).toBeLessThanOrEqual(
      stepBox!.x + stepBox!.width + 1,
    );

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(runbook, "remediation-fix-who-may-act-390");
  });

  test("on a German phone in dark: the record, where the fix was approved and Dismiss fix in German - never its Hide - a refusal of it in German, and a dry run's time", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const german: Record<string, string> = await dashboardWords("de");
    await openRunbookFixes(
      page,
      "fixes=runbook&cloudfix=would-run&fail=dismiss&lang=de&theme=dark",
    );

    const runbook: Locator = runbookFix(page);
    await expect(
      runbook.getByTestId("remediation-command-track-record-text"),
    ).toHaveText(
      filledIn(
        german["Worked {{worked}} of the {{count}} times it ran here before"]!,
        { worked: "2", count: "3" },
      ),
    );
    await expect
      .poll(() => {
        return readWords(approvalTitle(slackApprovedFix(page)));
      })
      .toBe(
        filledIn(german["Approved by {{name}} in Slack"]!, {
          name: "Maya Chen",
        }),
      );

    // Dismiss fix, never German's Hide, whatever the shared Dismiss reads.
    const dismiss: Locator = runbook.getByTestId("remediation-dismiss-button");
    await expect(dismiss).toHaveText(german["Dismiss fix"]!);
    expect(german["Dismiss fix"]).not.toBe(german["Hide"]);

    // Refused for want of the permission approving asks: why, in German.
    await dismiss.click();
    const refusal: Locator = runbook.getByTestId("remediation-action-error");
    await expect(refusal).toContainText(
      german["Could not save your action: the fix was not dismissed"]!,
      { timeout: 30000 },
    );
    await expect(refusal).toContainText(german[DISMISS_REFUSED]!);
    // Still waiting, its record and all.
    await expect(
      runbook.getByTestId("remediation-runbook-track-record"),
    ).toBeVisible();

    // The cloud fix's dry run, two minutes ago, as German says it.
    await openEveryFix(page);
    await expect
      .poll(() => {
        return readWords(
          remediationStep(page).getByTestId("remediation-dry-run-headline"),
        );
      })
      .toBe(filledIn(german[DRY_RUN_WOULD_RUN]!, { time: "vor 2 Minuten" }));

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await page.mouse.move(0, 0);
    await screenshotElement(
      remediationStep(page),
      "remediation-runbook-fixes-390-de-dark",
    );
  });
});

test("an App Platforms environment is named as one in the run's activity, beside a cloud resource (?linked=cloud)", async ({
  page,
}: {
  page: Page;
}) => {
  await page.setViewportSize({ width: 390, height: 900 });
  await openOnTab(
    page,
    INCIDENT_PATH,
    "telemetry-ai",
    "ai=running&linked=cloud",
  );
  await expect(liveInvestigation(page)).toBeVisible({ timeout: 30000 });

  await expect
    .poll(async () => {
      return (await stepTexts(page)).slice(0, 2);
    })
    .toEqual([
      "Starting investigation",
      "Read 2 open or recent alerts on cloud environment checkout-web (Production), cloud resource checkout-api and service checkout-api",
    ]);
  await expectNoSidewaysScroll(page, { tolerance: 1 });
});
