import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs";
import path from "path";

/*
 * EXECUTE SEVERAL ON-CALL POLICIES AT ONCE (#13651), on the real incident
 * overview page against the offline fixture (Fixture/Fixture.js).
 *
 * In a major incident a NOC pages the checkout, payments and database teams
 * together, and the Execute On-Call Policy dialog of the incident's feed
 * picked one policy at a time. It now picks several and starts each as if it
 * were started alone: one run (OnCallDutyPolicyExecutionLog) per policy,
 * created with the same request, one after the other. All started: the
 * dialog closes and the feed reads again. One did not start: the feed still
 * reads again, the dialog stays open with only that policy picked, says why
 * in the server's words and that the others started, and Execute starts
 * only it.
 * The jsdom suites (ExecuteOnCallPolicies, ExecuteOnCallPoliciesModal) cover
 * each rule; this one runs it on the page.
 */

// The fixture server's port: EVENT_OVERVIEW_FIXTURE_PORT, as the config and server.js read it.
const PORT: string = process.env["EVENT_OVERVIEW_FIXTURE_PORT"] || "4222";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-14T18:20:00.000Z");

function uuid(prefix: string, suffix: number): string {
  return `${prefix}-0000-4000-8000-${String(suffix).padStart(12, "0")}`;
}

const INCIDENT_ID: string = uuid("20000000", 1042);
const INCIDENT_PATH: string = `/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID}`;

// The incident before anyone acknowledged it, so its policies may be started.
const OPEN_INCIDENT: string = "state=created";

interface Policy {
  id: string;
  name: string;
}

// The project's policies that are not archived, in the order they are picked.
const CHECKOUT: Policy = {
  id: uuid("71000000", 1),
  name: "Checkout primary on-call",
};
const PAYMENTS: Policy = { id: uuid("71000000", 2), name: "Payments on-call" };
const DATABASE: Policy = { id: uuid("71000000", 3), name: "Database on-call" };
const PICKED: ReadonlyArray<Policy> = [CHECKOUT, PAYMENTS, DATABASE];

// Archived, so not offered: it pages no one.
const ARCHIVED_POLICY_NAME: string = "Checkout on-call (2025)";

const DIALOG_TITLE: string = "Execute On-Call Policy";
const DESCRIPTION: string =
  "Each policy you pick pages its people about this incident, level by level, until one of them answers or the incident is resolved.";

/*
 * A failure nothing explained on the server (?fail=execute-policy), as the
 * dialog says it: what happened, and the reference of its log lines.
 */
const FAILURE_REFERENCE: string = "4f1c9a2e";
const FAILURE_SENTENCE: string =
  "The server ran into a problem it could not explain.";

const RUN_MODEL: string = "OnCallDutyPolicyExecutionLog";
const FEED_MODEL: string = "IncidentFeed";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/event-overview-ui",
);

interface UnhandledRequest {
  kind: string;
  modelName?: string;
}

interface RecordedModelRequest {
  modelName: string;
}

interface RecordedWrite {
  modelName: string;
  data?: Record<string, unknown>;
}

interface FixtureState {
  unhandled: Array<UnhandledRequest>;
  listRequests: Array<RecordedModelRequest>;
  creates: Array<RecordedWrite>;
}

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

  await page.clock.setFixedTime(NOW);
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    (await fixture(page)).unhandled,
    "requests the fixture does not model",
  ).toEqual([]);
});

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

// The runs the dialog created, refused ones included, in the order sent.
async function runsCreated(page: Page): Promise<Array<RecordedWrite>> {
  return (await fixture(page)).creates.filter(
    (write: RecordedWrite): boolean => {
      return write.modelName === RUN_MODEL;
    },
  );
}

async function feedReads(page: Page): Promise<number> {
  return (await fixture(page)).listRequests.filter(
    (request: RecordedModelRequest): boolean => {
      return request.modelName === FEED_MODEL;
    },
  ).length;
}

// An id as a recorded write holds it.
function objectId(id: string): Record<string, string> {
  return { _type: "ObjectID", value: id };
}

// What one policy's run says, as the dialog sends it for the incident.
function expectRunOf(write: RecordedWrite | undefined, policy: Policy): void {
  expect(write?.data).toMatchObject({
    onCallDutyPolicyId: objectId(policy.id),
    triggeredByIncidentId: objectId(INCIDENT_ID),
    userNotificationEventType: "Incident Created",
    isObserverPage: false,
  });
}

function feedCard(page: Page): Locator {
  return page.getByTestId("card").filter({
    has: page.getByRole("heading", {
      level: 2,
      name: "Incident Feed",
      exact: true,
    }),
  });
}

/*
 * The feed's entry that says a member started a policy, by its link. The run
 * the incident began with is not one, though it names Checkout as well: "On-call
 * policy Checkout primary on-call started paging."
 */
function startedEntry(page: Page, policy: Policy): Locator {
  return feedCard(page)
    .getByRole("listitem")
    .filter({ hasText: `started on-call policy ${policy.name}.` })
    .getByRole("link", { name: policy.name, exact: true });
}

/*
 * Three on-call entries in a row fold into the newest (FeedTimeline's
 * bursts): its button unfolds the other two.
 */
function moreOnCallUpdates(page: Page): Locator {
  return feedCard(page).getByRole("button", {
    name: "Show 2 more on-call updates",
    exact: true,
  });
}

// Opens the incident and waits for its feed.
async function openIncident(page: Page, query: string): Promise<void> {
  await page.goto(`${INCIDENT_PATH}?${query}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
  await expect(
    feedCard(page).getByText("Rolling checkout-api back to 2026.09.14-1"),
  ).toBeVisible({ timeout: 30000 });
}

async function openDialog(page: Page): Promise<Locator> {
  await feedCard(page).getByTestId("feed-actions-button").click();
  await page.getByRole("menuitem", { name: DIALOG_TITLE, exact: true }).click();
  const dialog: Locator = page.getByRole("dialog", { name: DIALOG_TITLE });
  await expect(dialog).toBeVisible();
  return dialog;
}

function picker(dialog: Locator): Locator {
  return dialog.getByRole("combobox", { name: /^On-Call Policies/ });
}

function pickerMenu(page: Page): Locator {
  return page.getByTestId("entity-dropdown-menu");
}

function picked(dialog: Locator): Locator {
  return dialog.getByTestId("entity-dropdown-chip-label");
}

function submit(dialog: Locator): Locator {
  return dialog.getByTestId("modal-footer-submit-button");
}

// Picks each policy from the list, opening it again when a pick closed it.
async function pick(
  page: Page,
  dialog: Locator,
  policies: ReadonlyArray<Policy>,
): Promise<void> {
  for (const policy of policies) {
    if (!(await pickerMenu(page).isVisible())) {
      await picker(dialog).click();
    }
    await pickerMenu(page)
      .getByRole("option", { name: policy.name, exact: true })
      .click();
  }
  // Closed by a click beside it, so the dialog reads whole.
  await dialog.getByRole("heading", { name: DIALOG_TITLE }).click();
  await expect(pickerMenu(page)).toHaveCount(0);
}

async function screenshot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    animations: "disabled",
  });
}

test.describe("Execute On-Call Policy from the incident's feed (#13651)", () => {
  test("three policies picked are started one run apiece, in the order picked, and the feed reads again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openIncident(page, OPEN_INCIDENT);
    const dialog: Locator = await openDialog(page);

    await expect(dialog).toContainText(DESCRIPTION);
    await expect(submit(dialog)).toHaveText("Execute Policy");

    // The policies that are not archived, by name; the archived one is not offered.
    await picker(dialog).click();
    await expect(pickerMenu(page).getByRole("option")).toHaveText([
      CHECKOUT.name,
      DATABASE.name,
      PAYMENTS.name,
    ]);
    await expect(
      pickerMenu(page).getByRole("option", { name: ARCHIVED_POLICY_NAME }),
    ).toHaveCount(0);

    await pick(page, dialog, PICKED);
    await expect(picked(dialog)).toHaveText(
      PICKED.map((policy: Policy): string => {
        return policy.name;
      }),
    );
    await expect(submit(dialog)).toHaveText("Execute 3 Policies");
    expect(await runsCreated(page)).toEqual([]);
    await screenshot(page, "execute-on-call-policies-three-picked");

    const readsBefore: number = await feedReads(page);
    await submit(dialog).click();

    await expect(dialog).toHaveCount(0);
    await expect(page.getByText("3 on-call policies started")).toBeVisible();

    const runs: Array<RecordedWrite> = await runsCreated(page);
    expect(runs).toHaveLength(3);
    PICKED.forEach((policy: Policy, index: number) => {
      expectRunOf(runs[index], policy);
    });

    /*
     * The feed read again, and says who started each: the newest first,
     * the other two folded under it.
     */
    await expect
      .poll(async (): Promise<number> => {
        return await feedReads(page);
      })
      .toBeGreaterThan(readsBefore);
    await expect(startedEntry(page, DATABASE)).toHaveCount(1);
    const newest: Locator = feedCard(page)
      .getByRole("listitem")
      .filter({
        has: page.getByRole("link", { name: DATABASE.name, exact: true }),
      });
    await expect(newest).toContainText("Maya Chen");
    await expect(newest).toContainText(
      `started on-call policy ${DATABASE.name}.`,
    );
    await moreOnCallUpdates(page).click();
    for (const policy of PICKED) {
      await expect(startedEntry(page, policy)).toHaveCount(1);
    }
  });

  test("a policy that did not start stays picked, saying why and that the others started, and Execute starts only it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openIncident(page, `${OPEN_INCIDENT}&fail=execute-policy`);
    const dialog: Locator = await openDialog(page);

    await pick(page, dialog, PICKED);
    const readsBefore: number = await feedReads(page);
    await submit(dialog).click();

    // Which did not start, why in the server's words, and that the others did.
    const error: Locator = dialog.getByTestId("execute-on-call-policies-error");
    await expect(error).toBeVisible();
    await expect(error).toContainText("1 policy was not started");
    const failures: Locator = error.getByTestId(
      "execute-on-call-policies-failure",
    );
    await expect(failures).toHaveCount(1);
    await expect(failures).toContainText(DATABASE.name);
    await expect(failures).toContainText(FAILURE_SENTENCE);
    await expect(failures).toContainText(FAILURE_REFERENCE);
    await expect(
      error.getByTestId("execute-on-call-policies-started"),
    ).toHaveText("The other 2 policies were started.");

    // Only the one that did not start stays picked, and is what Execute starts.
    await expect(picked(dialog)).toHaveText([DATABASE.name]);
    await expect(submit(dialog)).toHaveText("Execute Policy");
    await expect(submit(dialog)).toBeEnabled();

    const runs: Array<RecordedWrite> = await runsCreated(page);
    expect(runs).toHaveLength(3);
    PICKED.forEach((policy: Policy, index: number) => {
      expectRunOf(runs[index], policy);
    });

    // The feed read again: the two that started are on it, the third is not.
    await expect
      .poll(async (): Promise<number> => {
        return await feedReads(page);
      })
      .toBeGreaterThan(readsBefore);
    await expect(startedEntry(page, CHECKOUT)).toHaveCount(1);
    await expect(startedEntry(page, PAYMENTS)).toHaveCount(1);
    await expect(startedEntry(page, DATABASE)).toHaveCount(0);
    await screenshot(page, "execute-on-call-policies-partial-failure");

    // Trying again starts only Database on-call, which starts this time.
    await submit(dialog).click();

    await expect(dialog).toHaveCount(0);
    await expect(page.getByText("On-call policy started")).toBeVisible();

    const retried: Array<RecordedWrite> = await runsCreated(page);
    expect(retried).toHaveLength(4);
    expectRunOf(retried[3], DATABASE);

    // Its entry leads the feed now, the two before it folded under it.
    await expect(startedEntry(page, DATABASE)).toHaveCount(1);
    await moreOnCallUpdates(page).click();
    for (const policy of PICKED) {
      await expect(startedEntry(page, policy)).toHaveCount(1);
    }
  });
});
