import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";

/*
 * A product's Slack page and its notification rules, in a browser, against
 * the offline fixture (ChatRules/Fixture): how much of a record's
 * description a rule's messages show (#14506).
 *
 * A customer's incidents carry long descriptions, and Slack showed all of
 * each one. A rule can show the first lines with a link to the rest, or
 * leave the description out. Most rules want all of it, so the choice is
 * folded at the end of the step that says what the rule posts: Updates, or
 * Destination for a monitor's rule, which has no Updates step.
 *
 * The fixture records what the page sends, so the tests check what was sent
 * as well as what was drawn.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-0000000000a1";
const INCIDENTS_PATH: string = `/dashboard/${PROJECT_ID}/incidents/workspace-connection-slack`;
const MONITORS_PATH: string = `/dashboard/${PROJECT_ID}/monitors/workspace-connection-slack`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/chat-rules-ui",
);

type Words = Record<string, string>;

// The Dashboard's words in a language, as the fixture draws them with ?lang=.
const wordsOf: (language: string) => Words = (language: string): Words => {
  return JSON.parse(
    fs.readFileSync(
      path.resolve(
        __dirname,
        `../../App/FeatureSet/Dashboard/src/Locales/${language}.json`,
      ),
      "utf8",
    ),
  ) as Words;
};

const CHOICE: string = "Description in Messages";
const FULL: string = "Full description";
const FIRST_LINES: string = "First lines";
const NONE: string = "No description";
const FIRST_LINES_SENTENCE: string =
  "Shows only the first lines of descriptions, with a link to the rest.";
const NONE_SENTENCE: string = "Leaves descriptions out of its messages.";

interface Written {
  model: string;
  id?: string;
  data: { name?: string; notificationRule: Record<string, unknown> };
}

interface Recorded {
  creates: Array<Written>;
  updates: Array<Written>;
  unhandled: Array<string>;
}

const recorded: (page: Page) => Promise<Recorded> = async (
  page: Page,
): Promise<Recorded> => {
  return (await page.evaluate(() => {
    return JSON.parse(
      JSON.stringify((window as unknown as { __fixture: unknown }).__fixture),
    );
  })) as Recorded;
};

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  // Nothing on the page may throw, and nothing it asks for goes unanswered.
  expect(pageErrors.get(page) || []).toEqual([]);
  expect((await recorded(page)).unhandled).toEqual([]);
});

const screenshot: (page: Page, name: string) => Promise<void> = async (
  page: Page,
  name: string,
): Promise<void> => {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}.png`),
    animations: "disabled",
  });
};

/*
 * A rule's card in the list: the innermost box that holds both its name and
 * its Test Rule button.
 */
const cardOf: (page: Page, name: string) => Locator = (
  page: Page,
  name: string,
): Locator => {
  return page
    .getByTestId("list-content")
    .locator("div")
    .filter({ hasText: name })
    .filter({
      has: page.getByRole("button", { name: "Test Rule", exact: true }),
    })
    .last();
};

// What a rule's card says it does, a line each.
const cardSays: (page: Page, name: string) => Locator = (
  page: Page,
  name: string,
): Locator => {
  return cardOf(page, name).getByTestId("notification-rule-summary");
};

const dialogOf: (page: Page) => Locator = (page: Page): Locator => {
  return page.getByRole("dialog");
};

const choice: (page: Page) => Locator = (page: Page): Locator => {
  return dialogOf(page).getByTestId("notification-rule-description");
};

/*
 * The line of the fold that holds the choice. A folded line lists what is
 * inside and an open one does not, so the fold is told by what it holds.
 */
const choiceFold: (page: Page) => Locator = (page: Page): Locator => {
  return dialogOf(page)
    .getByTestId("folded-section")
    .filter({ has: page.getByTestId("notification-rule-description") })
    .getByTestId("folded-section-header");
};

const next: (page: Page, name?: string) => Promise<void> = async (
  page: Page,
  name: string = "Next",
): Promise<void> => {
  await dialogOf(page).getByRole("button", { name, exact: true }).click();
};

const onStep: (page: Page, title: string) => Promise<void> = async (
  page: Page,
  title: string,
): Promise<void> => {
  await expect(
    dialogOf(page).locator('[aria-current="step"]').first(),
  ).toContainText(title);
};

/*
 * Opens a page of rules, then the form of a new rule named as given, on its
 * Destination step.
 */
const newRuleOnDestination: (
  page: Page,
  options: { path: string; query?: string; create: string; words?: Words },
) => Promise<void> = async (
  page: Page,
  options: { path: string; query?: string; create: string; words?: Words },
): Promise<void> => {
  const said: (key: string) => string = (key: string): string => {
    return options.words?.[key] || key;
  };

  await page.goto(`${options.path}${options.query ? `?${options.query}` : ""}`);
  await page
    .getByRole("button", { name: options.create, exact: true })
    .first()
    .click();
  await dialogOf(page)
    .getByRole("textbox", { name: said("Rule Name") })
    .fill("Leadership updates");
  await next(page, said("Next"));
  await onStep(page, said("Conditions"));
  await next(page, said("Next"));
  await onStep(page, said("Destination"));
};

test.describe("what a rule's card says", () => {
  test("a rule that shows less than all of a description says so, and one that shows all of it says nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(INCIDENTS_PATH);

    await expect(cardSays(page, "Leadership")).toContainText(
      FIRST_LINES_SENTENCE,
    );
    await expect(cardSays(page, "Customer support")).toContainText(
      NONE_SENTENCE,
    );
    await expect(cardSays(page, "Incident rooms")).toBeVisible();
    await expect(cardSays(page, "Incident rooms")).not.toContainText(
      /descriptions/,
    );

    await expectNoSidewaysScroll(page);
    await screenshot(page, "rules-1280");
  });

  test("on a phone and in dark mode the cards keep to their width", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${INCIDENTS_PATH}?theme=dark`);

    await expect(cardSays(page, "Leadership")).toContainText(
      FIRST_LINES_SENTENCE,
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "rules-390-dark");
  });
});

test.describe("an incident rule, on its Updates step", () => {
  const CREATE: string = "Create Incident Notification Rule";

  const toUpdates: (page: Page, query?: string) => Promise<void> = async (
    page: Page,
    query: string = "",
  ): Promise<void> => {
    await newRuleOnDestination(page, {
      path: INCIDENTS_PATH,
      query,
      create: CREATE,
    });
    await dialogOf(page)
      .getByRole("switch", { name: /^Post to existing channels/ })
      .click();
    await dialogOf(page)
      .getByPlaceholder("#incidents, #ops")
      .fill("#leadership");
    await next(page);
    await onStep(page, "Updates");
  };

  test("the choice is folded last on the step, on the full description", async ({
    page,
  }: {
    page: Page;
  }) => {
    await toUpdates(page);

    const fold: Locator = choiceFold(page);

    await expect(fold).toHaveCount(1);
    await expect(fold).toHaveAttribute("aria-expanded", "false");
    await expect(choice(page)).toBeHidden();
    // Nothing is set yet, so the line names the choice and no answer.
    await expect(fold).toContainText(CHOICE);
    await expect(fold).not.toContainText(FULL);

    // Under what the rule posts, which is what most people came for.
    const updates: Locator = dialogOf(page).getByRole("radio", {
      name: "Key updates only",
    });
    const [updatesBox, foldBox]: Array<FrameBox> = await boxesInOneFrame([
      updates,
      fold,
    ]);

    expect(foldBox!.y).toBeGreaterThan(updatesBox!.y);
    await screenshot(page, "updates-folded-1280");

    await fold.click();
    await expect(
      choice(page).getByRole("radio", { name: FULL, exact: true }),
    ).toBeChecked();
    await expect(choice(page).getByRole("radio")).toHaveCount(3);
    await fold.scrollIntoViewIfNeeded();
    await choice(page).scrollIntoViewIfNeeded();
    await screenshot(page, "updates-open-1280");
    await expectNoAxeViolations(page, {
      include: ["[data-testid='notification-rule-description']"],
    });
  });

  test("First lines is picked from the row, named on the folded line, sent with the rule and said on its card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await toUpdates(page);
    await dialogOf(page).getByText("Key updates only", { exact: true }).click();

    const fold: Locator = choiceFold(page);

    await fold.click();
    await choice(page).getByText(FIRST_LINES, { exact: true }).click();
    await expect(
      choice(page).getByRole("radio", { name: FIRST_LINES, exact: true }),
    ).toBeChecked();
    await choice(page).scrollIntoViewIfNeeded();
    await screenshot(page, "updates-first-lines-1280");

    // Folded again, the line says what was picked.
    await fold.click();
    await expect(fold).toContainText(`${CHOICE}: ${FIRST_LINES}`);
    // What the rule posts is as it was picked before.
    await expect(
      dialogOf(page).getByRole("radio", { name: "Key updates only" }),
    ).toBeChecked();

    await next(page);
    await onStep(page, "Video Call");
    await next(page, CREATE);
    await expect(dialogOf(page)).toHaveCount(0);

    const { creates }: Recorded = await recorded(page);

    expect(creates).toHaveLength(1);
    expect(creates[0]!.data.notificationRule).toMatchObject({
      existingChannelNames: "#leadership",
      descriptionToPost: "FirstLines",
      updatesToPost: [
        "ResolvedAndReopened",
        "SeverityChanges",
        "PublicNotes",
        "Postmortem",
      ],
    });
    await expect(cardSays(page, "Leadership updates")).toContainText(
      FIRST_LINES_SENTENCE,
    );
  });

  test("a rule nobody asked for less is sent without the choice", async ({
    page,
  }: {
    page: Page;
  }) => {
    await toUpdates(page);
    await next(page);
    await onStep(page, "Video Call");
    await next(page, CREATE);
    await expect(dialogOf(page)).toHaveCount(0);

    const { creates }: Recorded = await recorded(page);

    expect(creates).toHaveLength(1);
    expect(creates[0]!.data.notificationRule).not.toHaveProperty(
      "descriptionToPost",
    );
  });

  test("a saved rule opens on its answer, and Full description takes it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(INCIDENTS_PATH);
    await cardOf(page, "Customer support")
      .getByRole("button", { name: "More actions", exact: true })
      .click();
    await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
    await expect(dialogOf(page)).toBeVisible();
    await dialogOf(page)
      .getByRole("navigation", { name: "Progress" })
      .getByText("Updates", { exact: true })
      .click();
    await onStep(page, "Updates");

    const fold: Locator = choiceFold(page);

    await expect(fold).toContainText(`${CHOICE}: ${NONE}`);
    await fold.click();
    await expect(
      choice(page).getByRole("radio", { name: NONE, exact: true }),
    ).toBeChecked();
    await choice(page).getByText(FULL, { exact: true }).click();
    // An edit is saved from the last step, as every stepped form is.
    await next(page);
    await onStep(page, "Video Call");
    await next(page, "Save Changes");
    await expect(dialogOf(page)).toHaveCount(0);

    const { updates }: Recorded = await recorded(page);

    expect(updates).toHaveLength(1);
    expect(updates[0]!.data.notificationRule).not.toHaveProperty(
      "descriptionToPost",
    );
    expect(updates[0]!.data.notificationRule).toMatchObject({
      existingChannelNames: "customer-support, account-managers",
    });
    await expect(cardSays(page, "Customer support")).not.toContainText(
      NONE_SENTENCE,
    );
  });

  test("on a phone, in dark mode, the three answers fit", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await toUpdates(page, "theme=dark");

    await choiceFold(page).click();
    await choice(page).getByText(FIRST_LINES, { exact: true }).click();
    await choice(page).scrollIntoViewIfNeeded();

    await expectNoSidewaysScroll(page);
    await screenshot(page, "updates-first-lines-390-dark");
  });
});

test.describe("a monitor rule, which has no Updates step", () => {
  const CREATE: string = "Create Monitor Notification Rule";

  test("is asked last on Destination, under the channel's own fold, and the summary says what it does", async ({
    page,
  }: {
    page: Page;
  }) => {
    await newRuleOnDestination(page, { path: MONITORS_PATH, create: CREATE });
    await dialogOf(page)
      .getByRole("switch", { name: /^Create a channel for each monitor/ })
      .click();

    // Two folds, told apart by what each one's line lists.
    const channelFold: Locator = dialogOf(page)
      .getByTestId("folded-section-header")
      .filter({ hasText: "Channel Name Prefix" });
    const fold: Locator = choiceFold(page);

    await expect(channelFold).toHaveCount(1);
    await expect(fold).toHaveCount(1);
    await expect(fold).toContainText(CHOICE);
    await expect(fold).not.toContainText("Channel Name Prefix");

    const [channelBox, foldBox, summaryBox]: Array<FrameBox> =
      await boxesInOneFrame([
        channelFold,
        fold,
        dialogOf(page).getByTestId("notification-rule-summary-section"),
      ]);

    expect(foldBox!.y).toBeGreaterThan(channelBox!.y);
    expect(summaryBox!.y).toBeGreaterThan(foldBox!.y);

    await fold.scrollIntoViewIfNeeded();
    await screenshot(page, "monitor-destination-folded-1280");

    await fold.click();
    await choice(page).getByText(NONE, { exact: true }).click();
    await expect(
      dialogOf(page).getByTestId("notification-rule-summary"),
    ).toContainText(NONE_SENTENCE);
    await choice(page).scrollIntoViewIfNeeded();
    await screenshot(page, "monitor-destination-open-1280");

    await next(page, CREATE);
    await expect(dialogOf(page)).toHaveCount(0);

    const { creates }: Recorded = await recorded(page);

    expect(creates).toHaveLength(1);
    expect(creates[0]!.data.notificationRule).toMatchObject({
      shouldCreateNewChannel: true,
      descriptionToPost: "None",
    });
  });
});

describePageLanguages({
  languages: ["de", "ja", "fa"],
  address: (language: string): string => {
    return `${INCIDENTS_PATH}?lang=${language}`;
  },
  ready: (page: Page): Locator => {
    return page.getByTestId("list-content");
  },
});

/*
 * German runs longest and Persian right to left. A monitor's rule is drawn:
 * its Destination step holds the choice, the line it folds to and the summary
 * that says what the choice does.
 */
for (const { language, direction, width } of [
  { language: "de", direction: "ltr", width: 1280 },
  { language: "de", direction: "ltr", width: 390 },
  { language: "ja", direction: "ltr", width: 390 },
  { language: "fa", direction: "rtl", width: 1280 },
  { language: "fa", direction: "rtl", width: 390 },
] as const) {
  test(`${language} at ${width} pixels: the choice, its folded line and the summary in the reader's words`, async ({
    page,
  }: {
    page: Page;
  }) => {
    const words: Words = wordsOf(language);

    await page.setViewportSize({ width, height: 844 });
    await newRuleOnDestination(page, {
      path: MONITORS_PATH,
      query: `lang=${language}`,
      // The button's words are put together from the action and the rule's name.
      create: words["Create {{itemName}}"]!.replace(
        "{{itemName}}",
        words["Monitor Notification Rule"]!,
      ),
      words,
    });
    await expect(page.locator("html")).toHaveAttribute("dir", direction);
    // The summary says what a rule does once the rule posts somewhere.
    await dialogOf(page)
      .getByRole("switch", {
        name: words["Create a channel for each monitor"]!,
      })
      .click();

    const fold: Locator = choiceFold(page);

    await expect(fold).toContainText(words[CHOICE]!);
    await fold.click();
    await choice(page).getByText(words[FIRST_LINES]!, { exact: true }).click();
    await expect(
      dialogOf(page).getByTestId("notification-rule-summary"),
    ).toContainText(words[FIRST_LINES_SENTENCE]!);
    await choice(page).scrollIntoViewIfNeeded();
    await expectNoSidewaysScroll(page);
    await screenshot(page, `monitor-destination-${language}-${width}`);

    await fold.click();
    await expect(fold).toContainText(words[FIRST_LINES]!);
  });
}
