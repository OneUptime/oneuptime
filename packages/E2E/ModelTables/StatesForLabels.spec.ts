import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * Alert states that are for some labels alone (OneUptime issue #13775), in
 * real Chromium against the offline fixture (ModelTables/Fixture,
 * ?states=certificates): the production Alert State settings page, where a
 * state is given its labels, and the production Alerts list, whose Change
 * State offers the steps of a certificate's renewal on the alerts labelled
 * "certificate" and not on a full disk's.
 *
 * Which states a record is offered is a rule of its own
 * (Common/Utils/StateLabels), tested as one, and the header of a record's
 * page is EventOverview's. What is checked here is what jsdom cannot show:
 * the pages as drawn, at 1280 and 390 pixels, light and dark, and one person's
 * way through both of them.
 */

const PROJECT: string = "10000000-0000-4000-8000-000000000001";
const ALERTS: string = `/dashboard/${PROJECT}/alerts`;
const ALERT_STATES: string = `${ALERTS}/settings/state`;
const CERTIFICATES: string = "?states=certificates";

// The fixture's records.
const PAY_CERTIFICATE: string = "44000000-0000-4000-8000-000000000012";
const SHOP_CERTIFICATE: string = "44000000-0000-4000-8000-000000000011";
const DISK: string = "44000000-0000-4000-8000-000000000006";
const PAY_TITLE: string = "Certificate of pay.acme-commerce.example";
const SHOP_TITLE: string = "Certificate of shop.acme-commerce.example";
const DISK_TITLE: string = "ClickHouse disk filling up";
const CSR_SENT: string = "45000000-0000-4000-8000-000000000004";
const CERTIFICATE_RECEIVED: string = "45000000-0000-4000-8000-000000000005";
const PRODUCTION_LABEL: string = "21000000-0000-4000-8000-000000000001";
const CERTIFICATE_LABEL: string = "21000000-0000-4000-8000-000000000006";

const FIELD: string = "Only for alerts with these labels";

// What the list's durations are measured against.
const NOW: Date = new Date("2026-10-16T05:35:00.000Z");

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/model-tables-ui",
);

interface FixtureRecord {
  updates: Array<{
    tableName: string;
    id: string;
    data: Record<string, unknown>;
  }>;
  creates: Array<{ tableName: string; data: Record<string, unknown> }>;
  unmodelled: Array<string>;
}

// react-beautiful-dnd's warning about defaultProps, not these pages' doing.
const KNOWN_LIBRARY_WARNINGS: Array<string> = [
  "Support for defaultProps will be removed from memo components",
];

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });
  page.on("console", (message: { type: () => string; text: () => string }) => {
    if (
      message.type() === "error" &&
      !KNOWN_LIBRARY_WARNINGS.some((warning: string): boolean => {
        return message.text().includes(warning);
      })
    ) {
      errors.push(message.text());
    }
  });
  await page.clock.setFixedTime(NOW);
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
  // Every read the pages made is one the fixture answers as the API does.
  expect((await fixture(page)).unmodelled).toEqual([]);
});

async function fixture(page: Page): Promise<FixtureRecord> {
  return await page.evaluate((): FixtureRecord => {
    return (window as unknown as { __fixture: FixtureRecord }).__fixture;
  });
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `states-for-labels-${name}.png`),
    animations: "disabled",
  });
}

async function open(
  page: Page,
  address: string,
  width: number = 1280,
): Promise<void> {
  await page.setViewportSize({ width: width, height: width < 600 ? 844 : 900 });
  await page.goto(address);
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
  await expect(page.getByTestId("table-skeleton-loader")).toHaveCount(0);
}

// The rows of a list: its table rows, or on a phone its cards.
function rows(page: Page, tableId: string): Locator {
  return page.locator(`#${tableId}-body > tr, #${tableId}-body > div`);
}

// By the name its drag handle says: the other states' descriptions may hold the word.
function stateRow(page: Page, name: string): Locator {
  return rows(page, "alert-state-table").filter({
    has: page.getByRole("button", {
      name: `Drag to reorder Alert State: ${name}`,
      exact: true,
    }),
  });
}

function alertRow(page: Page, title: string): Locator {
  return rows(page, "alerts-table").filter({ hasText: title });
}

async function openEdit(page: Page, state: string): Promise<Locator> {
  await stateRow(page, state)
    .getByRole("button", { name: "Edit", exact: true })
    .click();
  const dialog: Locator = page.getByRole("dialog");
  await expect(dialog.getByRole("textbox").first()).toHaveValue(state);
  return dialog;
}

// The states Change State's list offers, in order, its list left open.
async function offeredStates(dialog: Locator): Promise<Array<string>> {
  await dialog.getByRole("combobox").first().click();
  const options: Locator = dialog
    .page()
    .locator(".ou-select__menu")
    .getByRole("option");
  await expect(options.first()).toBeVisible();
  return await options.allTextContents();
}

async function openChangeState(page: Page, title: string): Promise<Locator> {
  await alertRow(page, title).getByTestId("row-actions-more-button").click();
  await page
    .getByRole("menu")
    .getByRole("menuitem", { name: "Change State", exact: true })
    .click();
  const dialog: Locator = page.getByRole("dialog");
  await expect(dialog.getByTestId("modal-title")).toHaveText(
    "Change Alert State",
  );
  return dialog;
}

test.describe("Alerts > Settings > Alert State", () => {
  test("says nothing of labels while every state is for every alert", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_STATES);

    await expect(stateRow(page, "Acknowledged")).toBeVisible();
    await expect(page.getByText("Offered on", { exact: true })).toHaveCount(0);
    await expect(page.getByText("Every alert", { exact: true })).toHaveCount(0);
  });

  for (const [width, theme] of [
    [1280, "light"],
    [1280, "dark"],
    [390, "light"],
    [390, "dark"],
  ] as Array<[number, string]>) {
    test(`says which alerts each state is offered on, and which are for one label (${width}px, ${theme})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `${ALERT_STATES}${CERTIFICATES}${theme === "dark" ? "&theme=dark" : ""}`,
        width,
      );

      for (const [state, isForLabel] of [
        ["Created", false],
        ["Acknowledged", false],
        ["CSR sent to customer", true],
        ["Certificate received", true],
        ["Certificate deployed", true],
        ["Resolved", false],
      ] as Array<[string, boolean]>) {
        await expect(
          stateRow(page, state).getByText("certificate", { exact: true }),
          state,
        ).toHaveCount(isForLabel ? 1 : 0);
        await expect(
          stateRow(page, state).getByText("Every alert", { exact: true }),
          state,
        ).toHaveCount(isForLabel ? 0 : 1);
      }

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      // The rows fade in over the skeleton.
      await page.waitForTimeout(600);
      await screenshot(page, `settings-${width}-${theme}`);
    });
  }

  test("a state is given another label under More fields, and the list says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERT_STATES}${CERTIFICATES}`);

    const dialog: Locator = await openEdit(page, "CSR sent to customer");
    // Folded, the line says what is set inside it.
    await expect(dialog).toContainText(`${FIELD}: 1`);
    await expect(dialog.getByRole("combobox")).toHaveCount(0);

    await dialog.getByRole("button", { name: /^More fields/ }).click();
    await expect(dialog.getByRole("combobox")).toBeVisible();
    await expect(dialog).toContainText(FIELD);
    await expect(
      dialog.getByText("certificate", { exact: true }),
    ).toBeVisible();

    await dialog.getByRole("combobox").click();
    await page.getByRole("option", { name: "Production" }).click();
    await screenshot(page, "form-1280-light");
    await dialog.getByTestId("modal-footer-submit-button").click();
    await expect(dialog).toBeHidden();

    const updates: FixtureRecord["updates"] = (await fixture(page)).updates;
    expect(updates).toHaveLength(1);
    expect(updates[0]!.tableName).toBe("AlertState");
    expect(updates[0]!.id).toBe(CSR_SENT);
    expect(
      (updates[0]!.data["onlyForLabels"] as Array<Record<string, unknown>>).map(
        (label: Record<string, unknown>): unknown => {
          const id: unknown = label["_id"];
          return typeof id === "object" && id !== null
            ? (id as Record<string, unknown>)["value"]
            : id;
        },
      ),
    ).toEqual([CERTIFICATE_LABEL, PRODUCTION_LABEL]);

    for (const label of ["certificate", "Production"]) {
      await expect(
        stateRow(page, "CSR sent to customer").getByText(label, {
          exact: true,
        }),
      ).toBeVisible();
    }
  });

  test("a built-in state asks for no labels, and a new state keeps the question folded", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERT_STATES}${CERTIFICATES}`);

    const builtIn: Locator = await openEdit(page, "Acknowledged");
    await expect(builtIn.getByText("More fields")).toHaveCount(0);
    await expect(builtIn.getByText(FIELD)).toHaveCount(0);
    await builtIn.getByTestId("modal-footer-close-button").click();
    await expect(builtIn).toBeHidden();

    await page.getByRole("button", { name: "Create Alert State" }).click();
    const create: Locator = page.getByRole("dialog");
    await expect(
      create.getByRole("button", { name: /^More fields/ }),
    ).toHaveAttribute("aria-expanded", "false");
    await expect(create.getByRole("combobox")).toHaveCount(0);
  });
});

test.describe("Change State on the alerts list", () => {
  test("offers a certificate's alert the steps of its renewal, and a full disk's none of them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}${CERTIFICATES}`);

    const certificate: Locator = await openChangeState(page, PAY_TITLE);
    expect(await offeredStates(certificate)).toEqual([
      "CSR sent to customer",
      "Certificate received",
      "Certificate deployed",
      "Resolved",
    ]);
    await screenshot(page, "change-state-certificate");
    await page
      .locator(".ou-select__menu")
      .getByRole("option", { name: "CSR sent to customer" })
      .click();
    await certificate.getByTestId("modal-footer-submit-button").click();
    await expect(certificate).toBeHidden();
    await expect(alertRow(page, PAY_TITLE)).toContainText(
      "CSR sent to customer",
    );

    const disk: Locator = await openChangeState(page, DISK_TITLE);
    expect(await offeredStates(disk)).toEqual(["Acknowledged", "Resolved"]);

    expect(
      (await fixture(page)).creates.map(
        (created: FixtureRecord["creates"][number]): Array<unknown> => {
          return [
            created.tableName,
            created.data["alertId"],
            created.data["alertStateId"],
          ];
        },
      ),
    ).toEqual([["AlertStateTimeline", PAY_CERTIFICATE, CSR_SENT]]);
  });

  for (const [width, theme] of [
    [1280, "light"],
    [390, "dark"],
  ] as Array<[number, string]>) {
    test(`moves the selected alerts a step is for, and says why it left the other (${width}px, ${theme})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `${ALERTS}${CERTIFICATES}${theme === "dark" ? "&theme=dark" : ""}`,
        width,
      );

      for (const title of [PAY_TITLE, SHOP_TITLE, DISK_TITLE]) {
        await alertRow(page, title).getByRole("checkbox").first().check();
      }
      await page.getByText("Bulk Actions", { exact: true }).click();
      await page
        .getByRole("menu")
        .getByRole("menuitem", { name: "Change State", exact: true })
        .click();

      const dialog: Locator = page.getByRole("dialog");
      expect(await offeredStates(dialog)).toEqual([
        "Created",
        "Acknowledged",
        "CSR sent to customer",
        "Certificate received",
        "Certificate deployed",
        "Resolved",
      ]);
      await page
        .locator(".ou-select__menu")
        .getByRole("option", { name: "Certificate received" })
        .click();
      await dialog.getByTestId("modal-footer-submit-button").click();

      const result: Locator = page.getByRole("dialog");
      await expect(result).toContainText("2 Alerts updated");
      await expect(result).toContainText("1 Alert not changed");
      await expect(result).toContainText(DISK_TITLE);
      await expect(result).toContainText(
        "Certificate received is only for certain labels, and this one has none of them.",
      );
      await screenshot(page, `bulk-result-${width}-${theme}`);

      const moved: Array<unknown> = (await fixture(page)).creates.map(
        (created: FixtureRecord["creates"][number]): unknown => {
          expect(created.data["alertStateId"]).toBe(CERTIFICATE_RECEIVED);
          return created.data["alertId"];
        },
      );
      expect(moved.sort()).toEqual([SHOP_CERTIFICATE, PAY_CERTIFICATE]);
      expect(moved).not.toContain(DISK);
    });
  }
});
