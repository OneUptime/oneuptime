import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs";
import path from "path";
import {
  dropdownControl,
  dropdownIn,
  listDropdownOptions,
  pickDropdownOption,
  shownDropdownValue,
} from "../SuiteHelpers/Dropdowns";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * On-Call Duty -> Settings -> SMS & Call Limits (issue #14381): how many SMS
 * messages and calls an alert storm may send one person before the rest are
 * held and summed up in one. In a browser, against the offline fixture
 * (AcknowledgementTimeout/Fixture), beside on-call's own side menu.
 *
 * Off, it is one switch and one sentence, and nothing to decide. On, it is
 * filled in: three numbers in one row and the severities that always get
 * through, each saved the moment it is changed. What jsdom cannot show is
 * held here: the numbers sit in one line on a laptop and two to a line on a
 * phone, a long severity stays inside its picker, and nothing scrolls
 * sideways - in German, whose words are long, and in Persian, read from the
 * right. What each control says and sends is unit tested in packages/Common
 * (OnCallMessageLimitsCard).
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-0000000000d1";
const PAGE_PATH: string = `/dashboard/${PROJECT_ID}/on-call-duty/settings/sms-and-call-limits`;
const PORT: string =
  process.env["ACKNOWLEDGEMENT_TIMEOUT_FIXTURE_PORT"] || "4241";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/acknowledgement-timeout-ui",
);
const LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard/src/Locales",
);

const CARD: string = "on-call-message-limits";
const SWITCH: string = `${CARD}-switch`;
const NUMBERS: string = `${CARD}-numbers`;
const SMS: string = `${NUMBERS}-onCallSmsLimit`;
const CALLS: string = `${NUMBERS}-onCallPhoneCallLimit`;
const WINDOW: string = `${NUMBERS}-onCallLimitMinutes`;
const SEVERITIES: string = `${CARD}-severities`;
const INCIDENTS: string = `${SEVERITIES}-IncidentSeverity`;
const ALERTS: string = `${SEVERITIES}-AlertSeverity`;

const TITLE: string = "SMS & Call Limits";
const LONG_SEVERITY: string =
  "Payments platform degraded for customers in the EU";

const PHONE: { width: number; height: number } = { width: 390, height: 844 };

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture: a request to a real host is a test bug.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());

    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }

    await route.abort();
  });
});

test.afterEach(({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
});

async function openPage(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${PAGE_PATH}${query}`);
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
  await expect(page.getByTestId(SWITCH)).toBeVisible();
}

async function screenshot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `message-limits-${name}.png`),
    fullPage: true,
    animations: "disabled",
  });
}

interface RecordedUpdate {
  model: string;
  data: Record<string, unknown>;
}

// What the page has sent: each change on its own, by the project's columns.
async function sent(page: Page): Promise<Array<Record<string, unknown>>> {
  const updates: Array<RecordedUpdate> = await page.evaluate(
    (): Array<RecordedUpdate> => {
      return (
        window as unknown as { __fixture: { updates: Array<RecordedUpdate> } }
      ).__fixture.updates;
    },
  );

  return updates.map((update: RecordedUpdate): Record<string, unknown> => {
    expect(update.model).toBe("Project");

    return update.data;
  });
}

function localeOf(language: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as Record<string, string>;
}

test("off, it is one switch; on, it is filled in, and each change is saved on its own", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page);

  const settings: Locator = page.getByTestId(CARD);

  await expect(page.getByTestId(SWITCH)).toHaveAttribute(
    "aria-checked",
    "false",
  );
  await expect(settings.getByRole("combobox")).toHaveCount(0);
  await expectNoSidewaysScroll(page);
  await screenshot(page, "off-1280");

  await page.getByTestId(SWITCH).click();

  await expect(shownDropdownValue(page.getByTestId(SMS))).toHaveText("10");
  await expect(shownDropdownValue(page.getByTestId(CALLS))).toHaveText("5");
  await expect(shownDropdownValue(page.getByTestId(WINDOW))).toHaveText(
    /^5\sminutes$/,
  );
  await expect(page.getByTestId(INCIDENTS)).toContainText("Critical Incident");
  await expect(page.getByTestId(INCIDENTS)).not.toContainText("Major Incident");
  await expect(page.getByTestId(ALERTS)).toContainText("High");
  expect(await sent(page)).toEqual([{ limitOnCallSmsAndCalls: true }]);

  await pickDropdownOption(page, dropdownIn(page.getByTestId(SMS)), "3");
  await expect(page.getByTestId(`${NUMBERS}-status`)).toContainText("Saved");
  await pickDropdownOption(
    page,
    dropdownIn(page.getByTestId(ALERTS)),
    LONG_SEVERITY,
  );
  await expect(page.getByTestId(`${SEVERITIES}-status`)).toContainText("Saved");

  const changes: Array<Record<string, unknown>> = await sent(page);

  expect(changes).toHaveLength(3);
  expect(changes[1]).toEqual({ onCallSmsLimit: 3 });
  expect(Object.keys(changes[2]!)).toEqual(["onCallLimitExemptSeverityIds"]);
  expect(changes[2]!["onCallLimitExemptSeverityIds"]).toHaveLength(3);
  await expectNoSidewaysScroll(page);
  await screenshot(page, "on-1280");
});

test("on a laptop, the three numbers are one line, each as wide as the next", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, "?limit=on");

  const [sms, calls, window]: Array<FrameBox> = await boxesInOneFrame([
    dropdownControl(page.getByTestId(SMS)),
    dropdownControl(page.getByTestId(CALLS)),
    dropdownControl(page.getByTestId(WINDOW)),
  ]);

  expect(calls!.y).toBeCloseTo(sms!.y, 0);
  expect(window!.y).toBeCloseTo(sms!.y, 0);
  expect(calls!.width).toBeCloseTo(sms!.width, 0);
  expect(window!.width).toBeCloseTo(sms!.width, 0);
  expect(calls!.x).toBeGreaterThan(sms!.x + sms!.width);
  expect(window!.x).toBeGreaterThan(calls!.x + calls!.width);

  expect(
    await listDropdownOptions(page, dropdownIn(page.getByTestId(CALLS))),
  ).toEqual(["1", "2", "3", "5", "10", "15", "20", "30"]);
});

test("a change the server refuses goes back, and says why", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, "?limit=on&fail=save");
  await pickDropdownOption(page, dropdownIn(page.getByTestId(SMS)), "50");

  await expect(page.getByTestId(`${NUMBERS}-error`)).toContainText(
    "Say how many SMS messages: a whole number from 1 to 100.",
  );
  await expect(shownDropdownValue(page.getByTestId(SMS))).toHaveText("10");
  await screenshot(page, "refused-1280");
});

test("someone who may only read it sees it locked", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, "?limit=on&role=member");

  await expect(page.getByTestId(SWITCH)).toHaveAttribute(
    "aria-disabled",
    "true",
  );

  for (const picker of [SMS, ALERTS]) {
    await expect(
      page.getByTestId(picker).locator(".ou-select__control--is-disabled"),
    ).toHaveCount(1);
  }

  // Nor does a severity that was picked offer to be taken out.
  await expect(page.getByTestId(ALERTS)).toHaveText(/High/);
  await expect(page.getByTestId(ALERTS).getByRole("button")).toHaveCount(0);
  await screenshot(page, "locked-1280");
});

test("with SMS and calls off in the project, it says there is nothing to limit yet", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, "?limit=on&channels=off");

  await expect(page.getByTestId(CARD)).toContainText(
    "SMS and phone calls are off in this project, so there is nothing to limit yet.",
  );
  await expectNoSidewaysScroll(page);
  await screenshot(page, "channels-off-1280");
});

test("reads in dark mode", async ({ page }: { page: Page }) => {
  await openPage(page, "?limit=on&theme=dark");
  await expect(page.getByTestId(`${SEVERITIES}-row`)).toBeVisible();
  await screenshot(page, "on-dark-1280");
});

for (const language of ["de", "fa"]) {
  test(`in the Dashboard's own words, on a laptop and a phone: ${language}`, async ({
    page,
  }: {
    page: Page;
  }) => {
    const words: Record<string, string> = localeOf(language);

    await openPage(page, `?limit=on&lang=${language}`);
    await expect(
      page.getByRole("heading", { name: words[TITLE]!, exact: true }),
    ).toBeVisible();
    await expect(page.getByTestId(`${SEVERITIES}-row`)).toContainText(
      words["Severities that always get through"]!,
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, `on-${language}-1280`);

    await page.setViewportSize(PHONE);
    await expectNoSidewaysScroll(page);
    await screenshot(page, `on-${language}-390`);
  });
}

test.describe("on a 390px phone", () => {
  test.use({ viewport: PHONE });

  test("the numbers are two to a line, and a long severity stays inside its picker", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, "?limit=on");

    const [sms, calls, window]: Array<FrameBox> = await boxesInOneFrame([
      dropdownControl(page.getByTestId(SMS)),
      dropdownControl(page.getByTestId(CALLS)),
      dropdownControl(page.getByTestId(WINDOW)),
    ]);

    expect(calls!.y).toBeCloseTo(sms!.y, 0);
    expect(window!.y).toBeGreaterThan(sms!.y + sms!.height);
    expect(window!.width).toBeCloseTo(sms!.width, 0);

    await pickDropdownOption(
      page,
      dropdownIn(page.getByTestId(ALERTS)),
      LONG_SEVERITY,
    );
    await expect(page.getByTestId(`${SEVERITIES}-status`)).toContainText(
      "Saved",
    );

    const [picker, tag]: Array<FrameBox> = await boxesInOneFrame([
      dropdownControl(page.getByTestId(ALERTS)),
      page
        .getByTestId(ALERTS)
        .locator(".ou-select__multi-value")
        .filter({ hasText: "Payments" }),
    ]);

    expect(tag!.x).toBeGreaterThanOrEqual(picker!.x);
    expect(tag!.x + tag!.width).toBeLessThanOrEqual(picker!.x + picker!.width);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "on-390");
  });
});
