import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import {
  DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE,
  DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE,
} from "Common/Utils/Slo/SloBurnRateTemplate";
import fs from "fs/promises";
import path from "path";

/*
 * Renders the real Burn Rate Rules page against the offline fixture and
 * captures what a burn rate rule's two outputs actually look like.
 *
 * The assertions are not decoration around the screenshots: each one pins a
 * cell that reads from a NEW column, and every one of them would render a
 * silent fallback instead of failing if the column were missing from the
 * page's `selectMoreFields` — the exact bug the page's own comment warns
 * about.
 */

// The fixture server's port (playwright.slo-burn-rate.config.ts).
const PORT: string = process.env["SLO_BURN_RATE_FIXTURE_PORT"] || "4213";

const ROUTE: string =
  "/dashboard/10000000-0000-4000-8000-000000000001/slos/20000000-0000-4000-8000-000000000001/burn-rate-rules";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/slo-burn-rate",
);

const pageErrors: Map<Page, Array<string>> = new Map();

/*
 * `fullPage` is off for the modal shot: a fixed overlay stretched over a
 * full-page capture renders as a band of backdrop with the dialog floating in
 * the middle of it.
 */
async function screenshot(
  page: Page,
  name: string,
  fullPage: boolean = true,
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}.png`),
    fullPage: fullPage,
    animations: "disabled",
  });
}

test.beforeEach(async ({ page }: { page: Page }) => {
  pageErrors.set(page, []);
  page.on("pageerror", (error: Error): void => {
    pageErrors.get(page)!.push(error.message);
  });

  /*
   * Nothing may leave the fixture. A request that escaped to a real host
   * would make the screenshot depend on someone's dev stack being up.
   */
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());

    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }

    await route.abort();
  });

  await page.goto(ROUTE);
  await expect(
    page.getByText("Burn Rate Rules", { exact: true }).first(),
  ).toBeVisible();
});

test.afterEach(({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
});

test("the table reports what each rule declares, and where each output goes", async ({
  page,
}: {
  page: Page;
}) => {
  const fastBurn: ReturnType<Page["locator"]> = page
    .locator("tr")
    .filter({ hasText: "Fast burn" });
  const slowBurn: ReturnType<Page["locator"]> = page
    .locator("tr")
    .filter({ hasText: "Slow burn" });
  const emergency: ReturnType<Page["locator"]> = page
    .locator("tr")
    .filter({ hasText: "Budget emergency" });

  // The three shapes the Declares column can report.
  await expect(fastBurn).toContainText("Alert + Incident");
  await expect(slowBurn).toContainText("Alert");
  await expect(slowBurn).not.toContainText("Incident");
  await expect(emergency).toContainText("Incident");

  /*
   * An incident-only rule must not advertise an alert severity, an alert
   * on-call policy or alert owners — that would promise a page that will never
   * arrive.
   */
  await expect(emergency).toContainText("Incident: SEV1 - Critical");
  await expect(emergency).not.toContainText("Alert:");

  // Both outputs, each with its own severity and its own escalation.
  await expect(fastBurn).toContainText("Alert: Critical");
  await expect(fastBurn).toContainText("Incident: SEV1 - Critical");
  await expect(fastBurn).toContainText("Alert: Checkout on-call");
  await expect(fastBurn).toContainText("Incident: Major incident commander");

  /*
   * The options a responder would otherwise not know about, listed under the
   * Declares label - and only for an output the rule declares.
   */
  await expect(slowBurn).toContainText("Alert: resolved by hand");
  await expect(emergency).toContainText("Incident: private");
  await expect(fastBurn).toContainText("SLO owners added as owners");

  // Owners, per output.
  await expect(fastBurn).toContainText("Alert: Checkout team");
  await expect(fastBurn).toContainText("Incident: Jane Doe");
  await expect(fastBurn).toContainText("+ SLO owners");
  await expect(slowBurn).toContainText("Alert: None");
  await expect(emergency).toContainText("Incident: Major incident team");

  // Labels, once each across both outputs.
  await expect(fastBurn.getByText("checkout", { exact: true })).toHaveCount(1);
  await expect(fastBurn).toContainText("customer-impact");

  /*
   * The live pill. Fast burn was stamped 12 minutes ago with no resolve, so
   * both lifecycles are open.
   */
  await expect(fastBurn).toContainText("Firing");

  // A rule that has never declared anything reads as such, not as an error.
  await expect(emergency).toContainText("Never fired");

  /*
   * The firing lifecycle and the enabled flag are two different columns, and
   * both used to be called "Status".
   */
  await expect(page.getByRole("columnheader", { name: "Status" })).toHaveCount(
    1,
  );
  await expect(page.getByRole("columnheader", { name: "Enabled" })).toHaveCount(
    1,
  );
  await expect(page.getByRole("columnheader", { name: "Owners" })).toHaveCount(
    1,
  );
  await expect(page.getByRole("columnheader", { name: "Labels" })).toHaveCount(
    1,
  );

  await screenshot(page, "burn-rate-rules-table-synthetic");
});

/*
 * The create form is a wizard. These walk it, because the interesting part is
 * not that the fields exist — the unit suite pins that from the exported
 * arrays — but that the rail reacts: the incident step is absent until When
 * it fires says the rule declares one, and the alert step leaves when it says
 * the rule does not raise one.
 */

const STEP_RAIL: Array<string> = [
  "Rule",
  "Burn Window",
  "What It Declares",
  "Alert",
  "Incident",
];

/*
 * The rail in document order, so these assert the SEQUENCE and not just which
 * steps happen to exist. Steps render as plain list items inside the progress
 * nav — no role, no accessible name — so this reads the list rather than
 * looking them up by role.
 */
async function visibleSteps(page: Page): Promise<Array<string>> {
  const titles: Array<string> = await page
    .locator('nav[aria-label="Progress"] li')
    .allInnerTexts();

  return titles
    .map((title: string): string => {
      return title.trim();
    })
    .filter((title: string): boolean => {
      return title.length > 0;
    });
}

async function openCreateForm(page: Page): Promise<void> {
  await page
    .getByRole("button", { name: "Create SLO Burn Rate Rule" })
    .first()
    .click();

  await expect(
    page.getByText("Create New SLO Burn Rate Rule", { exact: true }),
  ).toBeVisible();
}

async function next(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Next", exact: true }).click();
}

/*
 * A toggle is found by its name: the title its row draws beside it as its
 * label (a switch field says nothing about being optional). The dialog is
 * drawn last, so the last match is the one in it.
 */
function toggle(page: Page, title: string): ReturnType<Page["locator"]> {
  return page.getByRole("switch", { name: title, exact: true }).last();
}

/*
 * What a rule opens is one question, When it fires, with three answers where
 * there were two switches (Create Alert, Declare Incident) that could both be
 * off. An answer is a radio button named by its title, its line under it.
 */
function whenItFires(page: Page): Locator {
  return page.getByRole("radiogroup", { name: /^When it fires/ }).last();
}

function answer(page: Page, title: string): Locator {
  return whenItFires(page).getByRole("radio", { name: title, exact: true });
}

async function fillRuleAndWindow(
  page: Page,
  name: string = "Fast burn",
): Promise<void> {
  // Step 1 - Rule.
  await page.getByPlaceholder("Fast burn").fill(name);
  await next(page);

  // Step 2 - Burn Window. Every field here is required, so fill them all.
  await page.getByPlaceholder("14.4").fill("14.4");
  await page.getByPlaceholder("60").first().fill("60");
  await page.getByPlaceholder("5").fill("5");
}

test("the wider form opens with only the steps for its enabled outputs", async ({
  page,
}: {
  page: Page;
}) => {
  await openCreateForm(page);

  /*
   * Incident defaults to false. BasicForm drops that step from both the
   * rail and the next/previous walk until the rule declares an incident.
   */
  expect(await visibleSteps(page)).toEqual([
    "Rule",
    "Burn Window",
    "What It Declares",
    "Alert",
  ]);

  const bounds: Awaited<ReturnType<Locator["boundingBox"]>> = await page
    .getByRole("dialog")
    .boundingBox();
  expect(bounds).not.toBeNull();
  expect(bounds!.width).toBe(1280);

  /*
   * A new rule is on: Enabled is on the edit form only, so the first step
   * asks for the name alone.
   */
  await expect(
    page.getByRole("switch", { name: "Enabled", exact: true }),
  ).toHaveCount(0);

  await screenshot(page, "burn-rate-rule-form-step-rule-synthetic", false);
});

test("the step rail follows the answer to When it fires", async ({
  page,
}: {
  page: Page;
}) => {
  await openCreateForm(page);
  await fillRuleAndWindow(page);
  await screenshot(page, "burn-rate-rule-form-step-window-synthetic", false);
  await next(page);

  /*
   * Step 3 - What It Declares: one question, before any output step. A new
   * rule starts on Create an alert, what the two columns' defaults make.
   */
  await expect(whenItFires(page).getByRole("radio")).toHaveCount(3);
  await expect(answer(page, "Create an alert")).toBeChecked();
  await expect(answer(page, "Declare an incident")).not.toBeChecked();
  await expect(answer(page, "Both")).not.toBeChecked();

  // Each answer says in a line what it opens.
  for (const line of [
    "Opens an alert for the team to look at.",
    "Opens an incident. Burn rate incidents never reach status pages.",
    "Opens an alert and an incident, each set up on the next steps.",
  ]) {
    await expect(
      whenItFires(page).getByText(line, { exact: true }),
    ).toBeVisible();
  }

  // The two switches it replaced are gone from the screen.
  for (const title of ["Create Alert", "Declare Incident"]) {
    await expect(
      page.getByRole("switch", { name: title, exact: true }),
    ).toHaveCount(0);
  }

  // The switch that applies to both outputs lives here, off by default.
  await expect(toggle(page, "Add SLO Owners as Owners")).toHaveAttribute(
    "aria-checked",
    "false",
  );

  await screenshot(page, "burn-rate-rule-form-step-declares-synthetic", false);

  // Both adds the incident's configuration step.
  await answer(page, "Both").click();
  await expect(answer(page, "Both")).toBeChecked();
  await expect
    .poll(() => {
      return visibleSteps(page);
    })
    .toEqual(STEP_RAIL);

  await screenshot(
    page,
    "burn-rate-rule-form-step-declares-both-synthetic",
    false,
  );

  // And Declare an incident takes the alert's step away again.
  await answer(page, "Declare an incident").click();
  await expect(answer(page, "Declare an incident")).toBeChecked();
  await expect
    .poll(() => {
      return visibleSteps(page);
    })
    .toEqual(["Rule", "Burn Window", "What It Declares", "Incident"]);

  /*
   * No answer opens nothing, so What It Declares is never the last step and
   * the old "This rule would do nothing" refusal has nothing left to catch.
   */
  await answer(page, "Create an alert").click();
  await expect
    .poll(() => {
      return visibleSteps(page);
    })
    .toEqual(["Rule", "Burn Window", "What It Declares", "Alert"]);
  await expect(
    page.getByText("This rule would do nothing", { exact: false }),
  ).toHaveCount(0);
});

const OUTPUT_SECTIONS: Array<string> = [
  "Description",
  "Ownership & Labels",
  "On-Call",
  "More fields",
];

async function setSection(
  page: Page,
  title: string,
  expanded: boolean,
): Promise<void> {
  const header: Locator = page.getByRole("button", {
    name: title,
    exact: true,
  });
  await expect(header).toBeVisible();
  if ((await header.getAttribute("aria-expanded")) !== String(expanded)) {
    await header.click();
  }
  await expect(header).toHaveAttribute("aria-expanded", String(expanded));
}

async function selectOption(
  page: Page,
  field: string,
  value: string,
): Promise<void> {
  await page.getByRole("combobox", { name: field }).click();
  await page.getByRole("option", { name: value, exact: true }).click();
}

/*
 * Owners are one people picker per output - people and teams in one list -
 * where there used to be an Owner Teams and an Owner Users dropdown. Opens
 * it, picks each name with one click, and closes it with Escape (which the
 * list keeps from closing the dialog).
 */
async function pickOwners(
  page: Page,
  output: string,
  names: Array<string>,
): Promise<void> {
  const owners: Locator = page.getByRole("group", { name: `${output} Owners` });
  await owners.getByRole("button", { name: "Add owner", exact: true }).click();

  const list: Locator = page.getByRole("dialog", {
    name: "Add owner",
    exact: true,
  });

  for (const name of names) {
    await list.getByRole("option").filter({ hasText: name }).click();
  }

  await page.keyboard.press("Escape");
  await expect(list).toHaveCount(0);

  for (const name of names) {
    await expect(
      owners.getByTestId("people-chip").filter({ hasText: name }),
    ).toBeVisible();
  }
}

async function openEditForm(page: Page, ruleName: string): Promise<void> {
  await page
    .locator("tr")
    .filter({ hasText: ruleName })
    .getByRole("button", { name: "Edit", exact: true })
    .click();
  await expect(
    page.getByRole("dialog", { name: "Edit SLO Burn Rate Rule", exact: true }),
  ).toBeVisible();
  await expect(page.getByPlaceholder("Fast burn")).toHaveValue(ruleName);
}

async function reachOutputStep(page: Page): Promise<void> {
  await next(page);
  await next(page);
  await next(page);
}

test("each output keeps title and severity beside collapsible optional sections", async ({
  page,
}: {
  page: Page;
}) => {
  await openCreateForm(page);
  await fillRuleAndWindow(page);
  await next(page);
  await answer(page, "Both").click();
  await next(page);

  for (const output of ["Alert", "Incident"]) {
    await expect(
      page.getByRole("textbox", { name: `${output} Title` }),
    ).toBeVisible();
    await expect(
      page.getByRole("combobox", { name: `${output} Severity` }),
    ).toBeVisible();
    await expect(
      page.getByPlaceholder("SLO burn rate: {{sloName}} — {{ruleName}}"),
    ).toBeVisible();
    await expect(
      page.getByRole("textbox", { name: `${output} Title` }),
    ).toHaveValue(DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE);
    await expect(
      page.getByRole("textbox", { name: `${output} Description` }),
    ).toHaveText(DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE);

    for (const title of OUTPUT_SECTIONS) {
      await expect(
        page.getByRole("button", { name: title, exact: true }),
      ).toHaveAttribute("aria-expanded", String(title === "Description"));
    }

    await screenshot(
      page,
      `burn-rate-rule-form-step-${output.toLowerCase()}-synthetic`,
      false,
    );

    await setSection(page, "Description", true);
    await expect(
      page.getByRole("textbox", { name: `${output} Description` }),
    ).toBeVisible();
    await setSection(page, "Ownership & Labels", true);
    // One picker for people and teams, then the labels.
    await expect(
      page
        .getByRole("group", { name: `${output} Owners` })
        .getByRole("button", { name: "Add owner", exact: true }),
    ).toBeVisible();
    await expect(
      page.getByRole("combobox", { name: `${output} Labels` }),
    ).toBeVisible();
    await setSection(page, "On-Call", true);
    await expect(
      page.getByRole("combobox", { name: `${output} On-Call Policies` }),
    ).toBeVisible();
    await setSection(page, "More fields", true);
    await expect(toggle(page, `Auto Resolve ${output}`)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(toggle(page, `Private ${output}`)).toHaveAttribute(
      "aria-checked",
      "false",
    );
    await expect(
      page.getByRole("textbox", { name: `${output} Remediation Notes` }),
    ).toBeVisible();

    const otherOutput: string = output === "Alert" ? "Incident" : "Alert";
    await expect(
      page.getByRole("combobox", { name: `${otherOutput} Severity` }),
    ).toHaveCount(0);

    if (output === "Alert") {
      await next(page);
    }
  }
});

interface OutputValues {
  output: "Alert" | "Incident";
  title: string;
  description: string;
  severity: string;
  team: string;
  user: string;
  label: string;
  policy: string;
  remediation: string;
}

const ALERT_VALUES: OutputValues = {
  output: "Alert",
  title: "Investigate {{sloName}}",
  description: "Alert context for {{ruleName}}",
  severity: "Warning",
  team: "Checkout team",
  user: "Sam Lee",
  label: "checkout",
  policy: "Checkout on-call",
  remediation: "Check the latest checkout deployment",
};

const INCIDENT_VALUES: OutputValues = {
  output: "Incident",
  title: "Coordinate response for {{sloName}}",
  description: "Incident context for {{ruleName}}",
  severity: "SEV2 - Major",
  team: "Major incident team",
  user: "Jane Doe",
  label: "customer-impact",
  policy: "Major incident commander",
  remediation: "Start the incident response call",
};

async function configureOutput(
  page: Page,
  values: OutputValues,
): Promise<void> {
  const output: string = values.output;
  await page
    .getByRole("textbox", { name: `${output} Title` })
    .fill(values.title);
  await selectOption(page, `${output} Severity`, values.severity);
  await setSection(page, "Description", true);
  await page
    .getByRole("textbox", { name: `${output} Description` })
    .fill(values.description);
  await setSection(page, "Ownership & Labels", true);
  await pickOwners(page, output, [values.user, values.team]);
  await selectOption(page, `${output} Labels`, values.label);
  await setSection(page, "On-Call", true);
  await selectOption(page, `${output} On-Call Policies`, values.policy);
  await setSection(page, "More fields", true);
  await toggle(page, `Auto Resolve ${output}`).click();
  await toggle(page, `Private ${output}`).click();
  await page
    .getByRole("textbox", { name: `${output} Remediation Notes` })
    .fill(values.remediation);

  // Saving a closed section must retain all of its values.
  for (const title of OUTPUT_SECTIONS) {
    await setSection(page, title, false);
  }
}

/*
 * The sections that open by themselves when a step comes up holding a value
 * in them: an Edit form, or a step drawn again after going back. More fields
 * is not one of them. Like every More fields section (getAdvancedFormSection)
 * it never opens itself, on Create or on Edit; folded, its header names the
 * fields inside and shows each set one as a chip saying what it is set to.
 */
const SECTIONS_OPENED_BY_A_VALUE: Array<string> = [
  "Description",
  "Ownership & Labels",
  "On-Call",
];

async function expectOutputValues(
  page: Page,
  values: OutputValues,
): Promise<void> {
  const output: string = values.output;
  for (const title of SECTIONS_OPENED_BY_A_VALUE) {
    await expect(
      page.getByRole("button", { name: title, exact: true }),
    ).toHaveAttribute("aria-expanded", "true");
  }

  /*
   * Folded, More fields still shows that all three of its fields are set,
   * and to what. The remediation notes are a paragraph, so their chip has
   * the name only. Then it opens to show the values themselves.
   */
  const moreFields: Locator = page.getByRole("button", {
    name: "More fields",
    exact: true,
  });
  await expect(moreFields).toHaveAttribute("aria-expanded", "false");
  await expect(
    moreFields.locator(
      "[data-testid='folded-section-item'][data-item-set='true']",
    ),
  ).toHaveText([
    `Auto Resolve ${output}: Off`,
    `Private ${output}: On`,
    `${output} Remediation Notes`,
  ]);
  await setSection(page, "More fields", true);

  await expect(
    page.getByRole("textbox", { name: `${output} Title` }),
  ).toHaveValue(values.title);
  await expect(
    page.getByRole("textbox", { name: `${output} Description` }),
  ).toHaveText(values.description);
  await expect(
    page.getByRole("textbox", { name: `${output} Remediation Notes` }),
  ).toHaveText(values.remediation);
  const dialog: Locator = page.getByRole("dialog");
  for (const value of [
    values.severity,
    values.team,
    values.user,
    values.label,
    values.policy,
  ]) {
    await expect(dialog.getByText(value, { exact: true })).toBeVisible();
  }
  await expect(toggle(page, `Auto Resolve ${output}`)).toHaveAttribute(
    "aria-checked",
    "false",
  );
  await expect(toggle(page, `Private ${output}`)).toHaveAttribute(
    "aria-checked",
    "true",
  );
}

test("creating and editing preserve both outputs' optional values and distinct routing", async ({
  page,
}: {
  page: Page;
}) => {
  // This covers a complete create plus two edit journeys for both outputs.
  test.setTimeout(180000);
  await openCreateForm(page);
  await fillRuleAndWindow(page, "Custom burn");
  await next(page);
  await answer(page, "Both").click();
  await toggle(page, "Add SLO Owners as Owners").click();
  await next(page);
  await configureOutput(page, ALERT_VALUES);
  await next(page);
  await configureOutput(page, INCIDENT_VALUES);

  /*
   * Go back with every optional section closed. The sections that open on a
   * value open again, More fields stays folded and its header shows what is
   * set, and the filled values survive both remounting a wizard step and the
   * final create request.
   */
  await page
    .locator('nav[aria-label="Progress"] li')
    .filter({ hasText: /^Alert$/ })
    .click();
  await expectOutputValues(page, ALERT_VALUES);
  await next(page);
  await expectOutputValues(page, INCIDENT_VALUES);
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Create SLO Burn Rate Rule", exact: true })
    .click();
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await openEditForm(page, "Custom burn");
  await page.getByPlaceholder("Fast burn").fill("Custom burn updated");
  await next(page);
  await next(page);
  // The rule's two columns read back as the answer they make.
  await expect(answer(page, "Both")).toBeChecked();
  await expect(toggle(page, "Add SLO Owners as Owners")).toHaveAttribute(
    "aria-checked",
    "true",
  );
  await next(page);
  await expectOutputValues(page, ALERT_VALUES);
  await page
    .getByRole("textbox", { name: "Alert Title" })
    .fill("Updated alert title");
  /*
   * Saved with these sections folded, More fields among them as an edit
   * that never opens it leaves it: the next open still finds every value.
   */
  await setSection(page, "Ownership & Labels", false);
  await setSection(page, "On-Call", false);
  await setSection(page, "More fields", false);
  await next(page);
  await expectOutputValues(page, INCIDENT_VALUES);
  await page
    .getByRole("textbox", { name: "Incident Title" })
    .fill("Updated incident title");
  await setSection(page, "Ownership & Labels", false);
  await setSection(page, "On-Call", false);
  await setSection(page, "More fields", false);
  await page.getByRole("button", { name: "Save Changes", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await openEditForm(page, "Custom burn updated");
  await reachOutputStep(page);
  await expectOutputValues(page, {
    ...ALERT_VALUES,
    title: "Updated alert title",
  });
  await next(page);
  await expectOutputValues(page, {
    ...INCIDENT_VALUES,
    title: "Updated incident title",
  });
});

test("editing expands configured sections and keeps empty defaults collapsed", async ({
  page,
}: {
  page: Page;
}) => {
  await openEditForm(page, "Fast burn");
  // Enabled is on the edit form, on for a rule that is on.
  await expect(toggle(page, "Enabled")).toHaveAttribute("aria-checked", "true");
  await reachOutputStep(page);
  for (const output of ["Alert", "Incident"]) {
    await expect(
      page.getByRole("textbox", { name: `${output} Title` }),
    ).toHaveValue("");
    await expect(
      page
        .getByRole("dialog")
        .getByText(output === "Alert" ? "Checkout team" : "Jane Doe", {
          exact: true,
        }),
    ).toBeVisible();
    for (const title of ["Ownership & Labels", "On-Call"]) {
      await expect(
        page.getByRole("button", { name: title, exact: true }),
      ).toHaveAttribute("aria-expanded", "true");
    }
    for (const title of ["Description", "More fields"]) {
      await expect(
        page.getByRole("button", { name: title, exact: true }),
      ).toHaveAttribute("aria-expanded", "false");
    }
    if (output === "Alert") {
      await next(page);
    }
  }
  await page.getByRole("button", { name: "Cancel", exact: true }).click();

  /*
   * A false auto-resolve value is set; a truthy-only check loses it. More
   * fields stays folded, as every More fields section does, and its header
   * shows the switch as off.
   */
  await openEditForm(page, "Slow burn");
  await reachOutputStep(page);
  const alertMoreFields: Locator = page.getByRole("button", {
    name: "More fields",
    exact: true,
  });
  await expect(alertMoreFields).toHaveAttribute("aria-expanded", "false");
  await expect(alertMoreFields).toContainText("Auto Resolve Alert: Off");
  await alertMoreFields.click();
  await expect(toggle(page, "Auto Resolve Alert")).toHaveAttribute(
    "aria-checked",
    "false",
  );
  await expect(
    page.getByRole("button", { name: "Ownership & Labels", exact: true }),
  ).toHaveAttribute("aria-expanded", "false");
  await page.getByRole("button", { name: "Cancel", exact: true }).click();

  await openEditForm(page, "Budget emergency");
  await reachOutputStep(page);
  await expect(
    page.getByRole("textbox", { name: "Incident Title" }),
  ).toBeVisible();
  const incidentMoreFields: Locator = page.getByRole("button", {
    name: "More fields",
    exact: true,
  });
  await expect(incidentMoreFields).toHaveAttribute("aria-expanded", "false");
  await expect(incidentMoreFields).toContainText("Private Incident: On");
  await incidentMoreFields.click();
  await expect(toggle(page, "Private Incident")).toHaveAttribute(
    "aria-checked",
    "true",
  );
});

test("validation reopens a collapsed section containing an invalid description", async ({
  page,
}: {
  page: Page;
}) => {
  await openCreateForm(page);
  await fillRuleAndWindow(page);
  await next(page);
  await answer(page, "Both").click();
  await next(page);
  await setSection(page, "Description", true);
  await page
    .getByRole("textbox", { name: "Alert Description" })
    .fill("x".repeat(50001));
  await setSection(page, "Description", false);
  await next(page);
  await expect(
    page.getByRole("button", { name: "Description", exact: true }),
  ).toHaveAttribute("aria-expanded", "true");
  await expect(
    page.getByText("Alert Description cannot be more than 50000 characters.", {
      exact: true,
    }),
  ).toBeVisible();
  await expect(
    page.getByRole("textbox", { name: "Alert Title" }),
  ).toBeVisible();

  await page
    .getByRole("textbox", { name: "Alert Description" })
    .fill("Valid description");
  await next(page);
  await expect(
    page.getByRole("textbox", { name: "Incident Title" }),
  ).toBeVisible();
});

test("the wider modal fits a narrow viewport and its sections work by keyboard", async ({
  page,
}: {
  page: Page;
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openCreateForm(page);
  await fillRuleAndWindow(page);
  await next(page);
  await next(page);
  const dialog: Locator = page.getByRole("dialog");
  const bounds: Awaited<ReturnType<Locator["boundingBox"]>> =
    await dialog.boundingBox();
  expect(bounds).not.toBeNull();
  expect(bounds!.x).toBeGreaterThanOrEqual(0);
  expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(390);
  expect(bounds!.height).toBeLessThanOrEqual(844);
  expect(
    await dialog.evaluate((element: HTMLElement | SVGElement): boolean => {
      return element.scrollWidth <= element.clientWidth;
    }),
  ).toBe(true);

  const description: Locator = page.getByRole("button", {
    name: "Description",
    exact: true,
  });
  await expect(description).toHaveAttribute("aria-expanded", "true");
  await description.focus();
  await page.keyboard.press("Space");
  await expect(description).toHaveAttribute("aria-expanded", "false");
  await description.focus();
  await page.keyboard.press("Enter");
  await expect(description).toHaveAttribute("aria-expanded", "true");
  await page
    .getByRole("textbox", { name: "Alert Description" })
    .fill("Written on a narrow screen");
  await description.focus();
  await page.keyboard.press("Space");
  await expect(description).toHaveAttribute("aria-expanded", "false");
  await selectOption(page, "Alert Severity", "Warning");
  await screenshot(page, "burn-rate-rule-form-narrow-synthetic", false);

  await dialog
    .getByRole("button", { name: "Create SLO Burn Rate Rule", exact: true })
    .click();
  await expect(dialog).toHaveCount(0);
});

test("default templates survive saving and reopening, and clearing them keeps the backend fallback", async ({
  page,
}: {
  page: Page;
}) => {
  await openCreateForm(page);
  await fillRuleAndWindow(page, "Default templates");
  await next(page);
  await answer(page, "Both").click();
  await next(page);

  for (const output of ["Alert", "Incident"]) {
    await expect(
      page.getByRole("textbox", { name: `${output} Title` }),
    ).toHaveValue(DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE);
    await expect(
      page.getByRole("textbox", { name: `${output} Description` }),
    ).toHaveText(DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE);
    await expect(
      page.getByRole("button", { name: "Description", exact: true }),
    ).toHaveAttribute("aria-expanded", "true");
    if (output === "Alert") {
      await next(page);
    }
  }
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Create SLO Burn Rate Rule", exact: true })
    .click();
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await openEditForm(page, "Default templates");
  await reachOutputStep(page);
  for (const output of ["Alert", "Incident"]) {
    const title: Locator = page.getByRole("textbox", {
      name: `${output} Title`,
    });
    const description: Locator = page.getByRole("textbox", {
      name: `${output} Description`,
    });
    await expect(title).toHaveValue(DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE);
    await expect(description).toHaveText(
      DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE,
    );
    await title.fill("");
    await description.fill("");
    if (output === "Alert") {
      await next(page);
    }
  }
  await page.getByRole("button", { name: "Save Changes", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await openEditForm(page, "Default templates");
  await reachOutputStep(page);
  for (const output of ["Alert", "Incident"]) {
    await expect(
      page.getByRole("textbox", { name: `${output} Title` }),
    ).toHaveValue("");
    await expect(
      page.getByRole("button", { name: "Description", exact: true }),
    ).toHaveAttribute("aria-expanded", "false");
    await setSection(page, "Description", true);
    await expect(
      page.getByRole("textbox", { name: `${output} Description` }),
    ).toBeEmpty();
    if (output === "Alert") {
      await next(page);
    }
  }
});

for (const disabledOutput of ["Alert", "Incident"]) {
  test(`a dropped ${disabledOutput.toLowerCase()} restores its configured values after saving and picking Both again`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEditForm(page, "Fast burn");
    await reachOutputStep(page);
    for (const output of ["Alert", "Incident"]) {
      await page
        .getByRole("textbox", { name: `${output} Title` })
        .fill(`Retained ${output.toLowerCase()} title`);
      await setSection(page, "Description", true);
      await page
        .getByRole("textbox", { name: `${output} Description` })
        .fill(`Retained ${output.toLowerCase()} description`);
      if (output === "Alert") {
        await next(page);
      }
    }

    await page
      .locator('nav[aria-label="Progress"] li')
      .filter({ hasText: /^What It Declares$/ })
      .click();
    // The answer that keeps the other output only.
    const keptAnswer: string =
      disabledOutput === "Alert" ? "Declare an incident" : "Create an alert";
    const enabledOutput: string =
      disabledOutput === "Alert" ? "Incident" : "Alert";
    await expect(answer(page, "Both")).toBeChecked();
    await answer(page, keptAnswer).click();
    await expect
      .poll(() => {
        return visibleSteps(page);
      })
      .toEqual(["Rule", "Burn Window", "What It Declares", enabledOutput]);
    await next(page);
    await expect(
      page.getByRole("textbox", { name: `${enabledOutput} Title` }),
    ).toHaveValue(`Retained ${enabledOutput.toLowerCase()} title`);
    await expect(
      page.getByRole("textbox", { name: `${disabledOutput} Title` }),
    ).toHaveCount(0);
    await page
      .getByRole("button", { name: "Save Changes", exact: true })
      .click();
    await expect(page.getByRole("dialog")).toHaveCount(0);

    await openEditForm(page, "Fast burn");
    await next(page);
    await next(page);
    await expect(answer(page, keptAnswer)).toBeChecked();
    await answer(page, "Both").click();
    await expect
      .poll(() => {
        return visibleSteps(page);
      })
      .toEqual(STEP_RAIL);
    await next(page);

    for (const output of ["Alert", "Incident"]) {
      await expect(
        page.getByRole("textbox", { name: `${output} Title` }),
      ).toHaveValue(`Retained ${output.toLowerCase()} title`);
      await expect(
        page.getByRole("textbox", { name: `${output} Description` }),
      ).toHaveText(`Retained ${output.toLowerCase()} description`);
      for (const section of ["Description", "Ownership & Labels", "On-Call"]) {
        await expect(
          page.getByRole("button", { name: section, exact: true }),
        ).toHaveAttribute("aria-expanded", "true");
      }
      const savedRelations: Array<string> =
        output === "Alert"
          ? ["Critical", "Checkout team", "Checkout on-call", "checkout"]
          : [
              "SEV1 - Critical",
              "Jane Doe",
              "Major incident commander",
              "checkout",
              "customer-impact",
            ];
      for (const relation of savedRelations) {
        await expect(
          page.getByRole("dialog").getByText(relation, { exact: true }),
        ).toBeVisible();
      }
      if (output === "Alert") {
        await next(page);
      }
    }
  });
}
