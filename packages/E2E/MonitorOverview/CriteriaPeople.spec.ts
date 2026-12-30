import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";

/*
 * THE PEOPLE A MONITOR'S CRITERIA NAME, ON ITS REAL CRITERIA PAGE, FOR A
 * MEMBER WHO IS NOT THE SERVER'S MASTER ADMIN (#13790).
 *
 * The criteria name people by their ids: an incident's owners and the
 * person each of its roles goes to, an alert's owners. The page read them
 * from the User model by those ids, and the server keeps a User to its own
 * person: for anyone but the server's master admin the read was refused
 * whole, and the Criteria card said "You do not have permission to access
 * another user's User." where the criteria should be. It reads them through
 * the project's memberships (TeamMember) now, which every member may read.
 *
 * The fixture answers the User model as the server does - the signed-in
 * person, Maya Chen, reads only her own account unless she is the server's
 * master admin (?admin=1) - and ?criteria=owners gives the Logs monitor's
 * incident criteria two owners, a team and an Incident Commander, and its
 * alert an owner. Screenshots go to output/playwright/monitor-overview-ui.
 */

const PORT: string = process.env["MONITOR_OVERVIEW_FIXTURE_PORT"] || "4223";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
// The fixture's Logs monitor whose Criteria page is the real one.
const TELEMETRY_MONITOR_ID: string = "70000000-0000-4000-8000-000000000200";
const CRITERIA_PATH: string = `/dashboard/${PROJECT_ID}/monitors/${TELEMETRY_MONITOR_ID}/criteria`;

// The fixture's people, by their ids.
const MAYA_ID: string = "80000000-0000-4000-8000-000000000001";
const SAM_ID: string = "80000000-0000-4000-8000-000000000002";
const JORDAN_ID: string = "80000000-0000-4000-8000-000000000003";

const USER_MODEL_REFUSAL: string =
  "You do not have permission to access another user's User.";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/monitor-overview-ui",
);

interface RecordedList {
  modelName: string;
  query: Record<string, unknown>;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();

test.use({ deviceScaleFactor: 2 });

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  const aborted: Array<string> = [];
  pageErrors.set(page, errors);
  abortedRequests.set(page, aborted);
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
    aborted.push(route.request().url());
    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    abortedRequests.get(page) || [],
    "requests that left the fixture server",
  ).toEqual([]);

  const unhandled: Array<unknown> = await page
    .evaluate((): Array<unknown> => {
      const state: { unhandled?: Array<unknown> } | undefined = (
        window as unknown as {
          __monitorOverviewFixture?: { unhandled?: Array<unknown> };
        }
      ).__monitorOverviewFixture;
      return JSON.parse(
        JSON.stringify(state?.unhandled || []),
      ) as Array<unknown>;
    })
    .catch((): Array<unknown> => {
      return [];
    });
  expect(unhandled, "requests the fixture does not model").toEqual([]);
});

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

async function listsRead(page: Page): Promise<Array<RecordedList>> {
  return page.evaluate((): Array<RecordedList> => {
    const state: { listRequests?: Array<RecordedList> } | undefined = (
      window as unknown as {
        __monitorOverviewFixture?: { listRequests?: Array<RecordedList> };
      }
    ).__monitorOverviewFixture;
    return JSON.parse(
      JSON.stringify(state?.listRequests || []),
    ) as Array<RecordedList>;
  });
}

async function openCriteriaPage(page: Page, query: string): Promise<void> {
  await page.clock.setFixedTime(NOW);
  await page.goto(`${CRITERIA_PATH}?${query}`);
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
  await expect(page.getByText("Log Count is above 100").first()).toBeVisible({
    timeout: 60000,
  });
}

// The name on each chip of every people list the criteria show, in order.
async function chipNames(page: Page): Promise<Array<string>> {
  const chips: Locator = page.getByTestId("people-chip");
  const names: Array<string> = [];

  for (const chip of await chips.all()) {
    names.push(((await chip.textContent()) || "").trim());
  }

  return names;
}

async function expectThePeopleNamed(page: Page): Promise<void> {
  await expect(page.getByText(USER_MODEL_REFUSAL)).toHaveCount(0);

  // The incident's owners, the team among them, and the alert's.
  await expect
    .poll(
      async (): Promise<Array<string>> => {
        return chipNames(page);
      },
      { timeout: 30000 },
    )
    .toEqual(
      expect.arrayContaining([
        expect.stringContaining("Sam Rivera"),
        expect.stringContaining("Jordan Patel"),
        expect.stringContaining("Checkout SRE"),
        expect.stringContaining("Maya Chen"),
      ]),
    );

  // The person the incident's role goes to.
  await expect(page.getByText("Incident Commander").first()).toBeVisible();
}

test.describe("A monitor's Criteria page names the people its criteria hold (#13790)", () => {
  test("for a member who is not the server's master admin: through the project's memberships, never the User model", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    await openCriteriaPage(page, "criteria=owners");
    await expectThePeopleNamed(page);

    const lists: Array<RecordedList> = await listsRead(page);

    expect(
      lists.filter((list: RecordedList): boolean => {
        return list.modelName === "User";
      }),
      "reads of the User model",
    ).toEqual([]);

    const memberships: Array<RecordedList> = lists.filter(
      (list: RecordedList): boolean => {
        return (
          list.modelName === "TeamMember" &&
          JSON.stringify(list.query).includes(SAM_ID)
        );
      },
    );

    expect(memberships).toHaveLength(1);

    for (const id of [SAM_ID, JORDAN_ID, MAYA_ID]) {
      expect(JSON.stringify(memberships[0]!.query)).toContain(id);
    }

    await screenshot(page, "criteria-people-member");
  });

  test("and for the server's master admin", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    await openCriteriaPage(page, "criteria=owners&admin=1");
    await expectThePeopleNamed(page);
  });
});
