import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import fsPromises from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";

/*
 * Global Runners - the Runners OneUptime runs for every project - on the
 * pages that show them, in a browser, against the offline fixture
 * (GlobalRunners/Fixture): Runbooks -> Runners with its Global Runners,
 * Custom Runners and Global Runners in This Project cards; a runbook step's
 * Runner picker, under the step's More fields, opened and picked by mouse
 * and by keyboard, and the line under each folded step that says where it
 * runs; the project's default Runner, set from the Runners list and a
 * Runner's own page, and the steps that run on it; whether global Runners
 * may use a secret runbook variable; and a Runner's own page, which lists
 * the code repositories that pick it - a Runner has no AI code fix switch,
 * in the Create Runner dialog or on its page. Then a phone, dark mode and
 * German.
 *
 * The maintainer's ask: "Please also show global runners here as well, and
 * people can create custom runners if they want more security. Global
 * runners are enabled by default. Just like we do for probes, and in
 * runbooks - do not show 'No runners added' - if there are global runner,
 * pick them by default but you should be able to pick a custom local runner
 * as well. Please make the UI simple and natural to understand as this
 * reduces decision paralysis." And then, on a Bash step's picker that
 * listed one Runner and no Global Runner: "Why can't I select a global
 * runner here when I have one? ... Please also have this runner drop down,
 * hidden in More, and by default select the global runner unless I have
 * custom runner set to default runner for the project". The fixture
 * records every save and create the pages make, so the tests check what
 * was sent as well as what was drawn.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-0000000000a1";
const RUNBOOK_ID: string = "20000000-0000-4000-8000-0000000000b1";
const PROD_RUNNER_ID: string = "40000000-0000-4000-8000-0000000000d1";
const OFFICE_RUNNER_ID: string = "40000000-0000-4000-8000-0000000000d2";

const RUNNERS_PAGE: string = `/dashboard/${PROJECT_ID}/runbooks/runners`;
const RUNNER_PAGE: string = `${RUNNERS_PAGE}/${PROD_RUNNER_ID}`;
// office-runner's own page (the fixture's runner=2).
const OFFICE_RUNNER_PAGE: string = `${RUNNERS_PAGE}/${OFFICE_RUNNER_ID}`;
const CHECKOUT_REPOSITORY_ID: string = "90000000-0000-4000-8000-000000000c01";
// web-app picks no Runner: it follows the project's default Runner.
const WEB_APP_REPOSITORY_ID: string = "90000000-0000-4000-8000-000000000c02";
const STEPS_PAGE: string = `/dashboard/${PROJECT_ID}/runbooks/${RUNBOOK_ID}/steps`;
const VARIABLES_PAGE: string = `/dashboard/${PROJECT_ID}/runbooks/settings/variables`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/global-runners-ui",
);

// The Dashboard's German words, as the fixture draws them with ?lang=de.
const GERMAN: Record<string, string> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../App/FeatureSet/Dashboard/src/Locales/de.json",
    ),
    "utf8",
  ),
) as Record<string, string>;

const GLOBAL_CHOICE: string = "Global Runner · Connected";
const GLOBAL_CHOICE_DESCRIPTION: string =
  "Run by OneUptime for every project, in a sandbox that reaches the internet only.";
const GLOBAL_HELP: string =
  "Runs in a sandbox that reaches the internet only, for up to 5 minutes. To reach your network, pick one of your Runners.";

// The card of the project's one switch.
const SWITCH_CARD: string = "Global Runners in This Project";

// A step's Execution timeout field, by its label ("Execution timeout seconds").
const EXECUTION_TIMEOUT_LABEL: RegExp = /^Execution timeout/;

// The old line under a folded step, which named no Runner.
const OLD_FOLDED_LINE: RegExp = /on a Runner$/;

// Runs of white space, read as one space.
const WHITE_SPACE_RUNS: RegExp = /\s+/g;

interface Recorded {
  updates: Array<{ model: string; id: string; data: Record<string, unknown> }>;
  creates: Array<{ model: string; data: Record<string, unknown> }>;
}

interface SavedStep {
  type: string;
  config: { agentId?: string };
}

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });
});

test.afterEach(({ page }: { page: Page }) => {
  // A page that threw while drawing is a bug even when the test passed.
  expect(pageErrors.get(page) || []).toEqual([]);
});

async function screenshot(page: Page, name: string): Promise<void> {
  await fsPromises.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

async function recorded(page: Page): Promise<Recorded> {
  return await page.evaluate((): Recorded => {
    return (window as unknown as { __fixture: Recorded }).__fixture;
  });
}

function headings(page: Page): Locator {
  return page.getByTestId("card-details-heading");
}

// The card whose heading is this title.
function card(page: Page, title: string): Locator {
  return page.getByTestId("card").filter({
    has: headings(page).getByText(title, { exact: true }),
  });
}

function useGlobalRunnersSwitch(page: Page): Locator {
  return page.getByTestId("use-global-runners-switch");
}

async function openRunners(page: Page, search: string = ""): Promise<void> {
  await page.goto(`${RUNNERS_PAGE}${search ? `?${search}` : ""}`);
  await expect(headings(page).first()).toBeVisible();
}

// A step's More fields fold, where its Runner is.
function moreFields(page: Page, stepIndex: number): Locator {
  return page.getByTestId(`runbook-step-${stepIndex}-more-fields`);
}

// Opens a step's More fields, if it is folded.
async function openMoreFields(page: Page, stepIndex: number): Promise<void> {
  const header: Locator = moreFields(page, stepIndex).getByTestId(
    "folded-section-header",
  );
  if ((await header.getAttribute("aria-expanded")) === "false") {
    await header.click();
  }
  await expect(header).toHaveAttribute("aria-expanded", "true");
}

// The Steps page, with every step opened, and each one's More fields.
async function openSteps(page: Page, search: string): Promise<void> {
  await page.goto(`${STEPS_PAGE}?page=steps${search ? `&${search}` : ""}`);
  for (const title of ["Look up the status page", "Restart the web service"]) {
    const header: Locator = page
      .getByTestId("runbook-step-header")
      .filter({ hasText: title });
    await expect(header).toBeVisible();
    const toggle: Locator = header.getByRole("button", { expanded: false });
    if ((await toggle.count()) > 0) {
      await toggle.first().click();
    }
  }
  for (const stepIndex of [0, 1]) {
    await openMoreFields(page, stepIndex);
  }
}

// What a step's folded More fields line says its Runner is.
function foldedRunner(page: Page, stepIndex: number): Locator {
  return moreFields(page, stepIndex).locator(
    '[data-testid="folded-section-item"][data-item-key="runner"]',
  );
}

function picker(page: Page, stepIndex: number): Locator {
  return page.getByTestId(`runbook-step-${stepIndex}-runner`);
}

/*
 * Waits until nothing on the page moves: two frames for React to draw, then
 * every finite animation and transition finished. A picker's menu takes its
 * place when it opens and keeps it, so a picker opened while a step above it
 * is still unfolding leaves its menu where the picker was - outside the
 * viewport, where a click can never reach it (a 14.0.88 release gate run
 * retried one for 90 seconds).
 */
async function pageAtRest(page: Page): Promise<void> {
  await page.evaluate(async () => {
    await new Promise((resolve: (value: unknown) => void) => {
      requestAnimationFrame(() => {
        requestAnimationFrame(resolve);
      });
    });
    await Promise.all(
      document
        .getAnimations()
        .filter((animation: Animation) => {
          return animation.effect?.getTiming().iterations !== Infinity;
        })
        .map((animation: Animation) => {
          return animation.finished.catch(() => {
            return undefined;
          });
        }),
    );
  });
}

async function openPicker(page: Page, stepIndex: number): Promise<Locator> {
  await expect(picker(page, stepIndex)).toBeVisible();
  await pageAtRest(page);
  await picker(page, stepIndex).getByRole("combobox").click();
  const options: Locator = page.getByRole("option");
  await expect(options.first()).toBeVisible();
  return options;
}

/*
 * "Changes saved", said in the corner where the Dashboard says a change
 * worked: a toast, not a "Saved" dialog to click away (#9120).
 */
function changesSavedToast(page: Page): Locator {
  return page.getByTestId("toast").filter({
    has: page
      .getByTestId("toast-title")
      .getByText("Changes saved", { exact: true }),
  });
}

async function saveSteps(page: Page): Promise<Array<SavedStep>> {
  const before: number = (await recorded(page)).updates.length;
  await page.getByRole("button", { name: "Save Steps" }).click();
  await expect
    .poll(async (): Promise<number> => {
      return (await recorded(page)).updates.length;
    })
    .toBe(before + 1);
  // The page says it saved, without a dialog over the steps.
  const saved: Locator = changesSavedToast(page);
  await expect(saved).toBeVisible();
  await expect(saved).toHaveAttribute("data-toast-type", "success");
  await expect(page.getByTestId("modal")).toHaveCount(0);
  // Closed, so the next save's toast is its own.
  await saved.getByTestId("toast-dismiss").click();
  await expect(saved).toHaveCount(0);
  const updates: Recorded["updates"] = (await recorded(page)).updates;
  const last: Recorded["updates"][number] = updates[updates.length - 1]!;
  expect({ model: last.model, id: last.id }).toEqual({
    model: "Runbook",
    id: RUNBOOK_ID,
  });
  return last.data["steps"] as Array<SavedStep>;
}

test.describe("Runbooks → Runners on a server that runs global Runners", () => {
  test("the global Runners come first, read-only, then the project's own, then the switch, with no empty 'no Runners' box", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page);

    // In the order a person reads them, top to bottom.
    await expect(headings(page)).toHaveText([
      "Global Runners",
      "Custom Runners",
      SWITCH_CARD,
    ]);
    const tops: Array<number> = (
      await boxesInOneFrame(
        ["Global Runners", "Custom Runners", SWITCH_CARD].map(
          (title: string): Locator => {
            return card(page, title);
          },
        ),
      )
    ).map((box: FrameBox): number => {
      return box.y;
    });
    expect(
      [...tops].sort((a: number, b: number) => {
        return a - b;
      }),
    ).toEqual(tops);

    // The bundled global Runner, connected; nobody in a project changes it.
    const globalCard: Locator = card(page, "Global Runners");
    const bundled: Locator = globalCard
      .getByRole("row")
      .filter({ hasText: "Runs with this server." });
    await expect(bundled).toContainText("Global Runner");
    await expect(bundled).toContainText("Connected");
    await expect(
      globalCard.getByRole("button", { name: "Create Runner" }),
    ).toHaveCount(0);
    await expect(globalCard.getByTestId("row-actions-more-button")).toHaveCount(
      0,
    );
    // What they run: JavaScript steps, and AI code fixes too (#5302).
    await expect(globalCard).toContainText(
      "By default they run JavaScript steps, in an internet-only sandbox, and AI code fixes.",
    );
    // One line across the card, as Global Probes' is.
    const descriptionLines: number = await globalCard
      .getByTestId("card-description")
      .evaluate((element: Element): number => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        const lineHeight: number =
          parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.2;
        return Math.round(element.getBoundingClientRect().height / lineHeight);
      });
    expect(descriptionLines).toBe(1);

    /*
     * The project's own Runners: none yet, so one plain sentence says why
     * to add one, with the button that does - never "No Runners yet".
     */
    const customCard: Locator = card(page, "Custom Runners");
    await expect(customCard.getByTestId("table-empty-state-title")).toHaveText(
      /^Add a Runner of your own\.?$/,
    );
    await expect(
      customCard.getByRole("button", { name: "Create Runner" }).first(),
    ).toBeVisible();
    await expect(page.getByText(/no runners/i)).toHaveCount(0);

    // Global Runners are on by default.
    await expect(useGlobalRunnersSwitch(page)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    const switchCard: Locator = card(page, SWITCH_CARD);
    await expect(switchCard).toContainText(
      "Steps and code repositories that pick one of your Runners always run on it.",
    );
    await expect(switchCard).toContainText(
      "JavaScript steps and code repositories that pick no Runner run on a global Runner.",
    );
    // Said once: the card's title is not the switch's name.
    await expect(switchCard.getByText("Use global Runners")).toHaveCount(1);
    await screenshot(page, "runners");
  });

  test("turning Use global Runners off asks first; Cancel saves nothing; confirming saves it, and on again saves without asking", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page);
    const modal: Locator = page.getByTestId("modal");

    await useGlobalRunnersSwitch(page).click();
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("Stop using global Runners?");
    await expect(modal).toContainText(
      "JavaScript steps and code repositories that pick no Runner stop running until they pick one of yours. Work queued for a global Runner will not run.",
    );
    await screenshot(page, "stop-using-global-runners");
    await modal.getByRole("button", { name: "Cancel" }).click();
    await expect(modal).toBeHidden();
    await expect(useGlobalRunnersSwitch(page)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect((await recorded(page)).updates).toEqual([]);

    await useGlobalRunnersSwitch(page).click();
    await modal
      .getByRole("button", { name: "Stop Using Global Runners" })
      .click();
    await expect(useGlobalRunnersSwitch(page)).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect((await recorded(page)).updates).toEqual([
      {
        model: "Project",
        id: PROJECT_ID,
        data: { useGlobalRunners: false },
      },
    ]);
    // Both cards now say what the project does instead.
    await expect(card(page, "Global Runners")).toContainText(
      "This project does not use them, so steps and code repositories run on yours.",
    );
    await expect(card(page, SWITCH_CARD)).toContainText(
      "Every step and code repository runs on one of your Runners. One that picks none does not run.",
    );

    // Turning it back on loses nothing, so it does not ask.
    await useGlobalRunnersSwitch(page).click();
    await expect(modal).toBeHidden();
    await expect(useGlobalRunnersSwitch(page)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect((await recorded(page)).updates[1]).toEqual({
      model: "Project",
      id: PROJECT_ID,
      data: { useGlobalRunners: true },
    });
  });

  test("the switch is reached and flipped from the keyboard", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page);

    await useGlobalRunnersSwitch(page).focus();
    await page.keyboard.press("Space");
    const modal: Locator = page.getByTestId("modal");
    await expect(modal).toContainText("Stop using global Runners?");
    await modal
      .getByRole("button", { name: "Stop Using Global Runners" })
      .press("Enter");
    await expect(useGlobalRunnersSwitch(page)).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });

  test("a global Runner that is not heard from says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "gstatus=disconnected&global=2");
    const rows: Locator = card(page, "Global Runners").locator("tbody tr");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText("Disconnected");
    await expect(rows.nth(1)).toContainText("global-runner-frankfurt");

    await openRunners(page, "gstatus=never");
    await expect(card(page, "Global Runners")).toContainText("Never connected");
  });

  /*
   * The card says global Runners run AI code fixes, so a global Runner
   * that takes none - one of an older release, or one whose host turned
   * them off; the server works it out, and only a master admin is told
   * which - says so under its status, in amber. Connected, it still runs
   * JavaScript steps.
   */
  test("a global Runner that takes no AI code fixes says so under its status, in amber, in the reader's language", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "global=2&gfix=0");

    const globalCard: Locator = card(page, "Global Runners");
    const lines: Locator = globalCard.getByTestId(
      "global-runner-row-takes-no-code-fixes",
    );
    await expect(lines).toHaveCount(2);
    await expect(lines.first()).toHaveText("Takes no AI code fixes");
    await expect(lines.first()).toHaveCSS("color", "rgb(180, 83, 9)");

    // Under its status, in the same cell: connected, it runs steps.
    const statusCell: Locator = lines.first().locator("xpath=ancestor::td[1]");
    await expect(statusCell).toContainText("Connected");
    const [status, line] = await boxesInOneFrame([
      statusCell.getByText("Connected", { exact: true }),
      lines.first(),
    ]);
    expect(status).not.toBeNull();
    expect(line).not.toBeNull();
    expect(line!.y).toBeGreaterThan(status!.y);

    // Only the global Runners: never the project's own.
    await expect(card(page, "Custom Runners")).not.toContainText(
      "Takes no AI code fixes",
    );
    await screenshot(page, "global-runners-take-no-code-fixes");

    // In German, as the Dashboard words it.
    await openRunners(page, "global=1&gfix=0&lang=de");
    await expect(
      page.getByTestId("global-runner-row-takes-no-code-fixes"),
    ).toHaveText(GERMAN["Takes no AI code fixes"]!);

    // Global Runners that take them: nothing more under their status.
    await openRunners(page, "global=2");
    await expect(
      page.getByTestId("global-runner-row-takes-no-code-fixes"),
    ).toHaveCount(0);
  });

  test("someone who may only read sees the switch, locked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "role=viewer");

    await expect(useGlobalRunnersSwitch(page)).toBeDisabled();
    await useGlobalRunnersSwitch(page).click({ force: true });
    await expect(page.getByTestId("modal")).toHaveCount(0);
    expect((await recorded(page)).updates).toEqual([]);
  });
});

test.describe("Runbooks → Runners on a server with no global Runner", () => {
  test("lists the project's own Runners only, as it always did", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "global=0");

    await expect(headings(page)).toHaveText(["Runners"]);
    await expect(useGlobalRunnersSwitch(page)).toHaveCount(0);
    await expect(page.getByTestId("add-global-runners-hint")).toHaveCount(0);
    await expect(page.getByText(/no runners/i)).toHaveCount(0);
  });

  test("tells a master admin where global Runners are added", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "global=0&admin=1");

    const hint: Locator = page.getByTestId("add-global-runners-hint");
    await expect(hint).toContainText(
      "Add global Runners in Admin Dashboard → Global Runners.",
    );
    const link: Locator = hint.getByRole("link", {
      name: "Admin Dashboard → Global Runners",
    });
    await expect(link).toHaveAttribute(
      "href",
      /\/admin\/settings\/global-runners$/,
    );
    await expect(link).toHaveAttribute("target", "_blank");
  });
});

test.describe("a step's Runner picker", () => {
  test("a JavaScript step starts on Global Runner, offered first; one of yours is picked by keyboard, and Global Runner again by mouse", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2");

    await expect(picker(page, 0)).toContainText(GLOBAL_CHOICE);
    await expect(
      picker(page, 0).getByTestId("runbook-step-0-runner-help"),
    ).toHaveText(GLOBAL_HELP);

    const options: Locator = await openPicker(page, 0);
    await expect(options).toHaveCount(3);
    await expect(options.nth(0)).toContainText(GLOBAL_CHOICE);
    await expect(options.nth(0)).toContainText(GLOBAL_CHOICE_DESCRIPTION);
    await expect(options.nth(1)).toHaveText("prod-eu-west-1 · Connected");
    await expect(options.nth(2)).toHaveText("office-runner · Disconnected");
    await screenshot(page, "picker-open");

    // The keyboard moves past Global Runner to the first of the project's own.
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(picker(page, 0)).toContainText("prod-eu-west-1 · Connected");
    await expect(
      picker(page, 0).getByTestId("runbook-step-0-runner-help"),
    ).not.toContainText("global Runner");

    let saved: Array<SavedStep> = await saveSteps(page);
    expect(
      saved.map((step: SavedStep) => {
        return [step.type, step.config.agentId];
      }),
    ).toEqual([
      ["JavaScript", PROD_RUNNER_ID],
      ["Bash", ""],
    ]);

    // Back to Global Runner by mouse: the step names no Runner again.
    await (await openPicker(page, 0))
      .filter({ hasText: GLOBAL_CHOICE })
      .click();
    await expect(picker(page, 0)).toContainText(GLOBAL_CHOICE);
    saved = await saveSteps(page);
    expect(saved[0]!.config.agentId).toBe("");
  });

  /*
   * "Why can't I select a global runner here when I have one?" It is in
   * the list - last, saying it runs JavaScript steps only - and cannot be
   * picked.
   */
  test("a Bash step offers the project's own Runners, and shows the Global Runner last as not open to it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2");

    const options: Locator = await openPicker(page, 1);
    await expect(options).toHaveCount(3);
    await expect(options.nth(0)).toHaveText("prod-eu-west-1 · Connected");
    await expect(options.nth(1)).toHaveText("office-runner · Disconnected");
    await expect(options.nth(2)).toContainText("Global Runner");
    await expect(options.nth(2)).toContainText("Runs JavaScript steps only.");
    await expect(options.nth(2)).toHaveAttribute("aria-disabled", "true");
    await screenshot(page, "bash-picker-global-not-open");

    /*
     * Picking it does nothing: the step still has no Runner. (Clicked
     * anyway - force skips Playwright's own wait for an enabled option.)
     */
    await options.nth(2).click({ force: true });
    await expect(options.nth(2)).toHaveAttribute("aria-disabled", "true");
    await expect(picker(page, 1)).toContainText("Select a Runner");
    expect((await recorded(page)).updates).toEqual([]);
  });

  test("a Bash step that picked none says why the Global Runner is not open to it, and how to go on", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2");

    const help: Locator = picker(page, 1).getByTestId(
      "runbook-step-1-runner-help",
    );
    await expect(help).toHaveText(
      "Bash steps run on a Runner of your own, inside your network: the Global Runner runs JavaScript steps only. Pick one, or make one the project default under Runbooks › Runners.",
    );
    await expect(
      help.getByRole("link", { name: "Runbooks › Runners" }),
    ).toHaveAttribute("target", "_blank");
  });

  test("with no Runner of its own, a Bash step says what to do instead of an empty box", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=0");

    await expect(
      page.getByTestId("runbook-step-1-runner-nothing-to-pick"),
    ).toHaveText(
      "Bash steps run on a Runner of your own, inside your network: the Global Runner runs JavaScript steps only. Add one under Runbooks › Runners, then pick it here.",
    );
    // The JavaScript step still runs: on Global Runner, the one choice.
    await expect(picker(page, 0)).toContainText(GLOBAL_CHOICE);
    await expect(await openPicker(page, 0)).toHaveCount(1);
    await screenshot(page, "steps-no-runner-of-its-own");
  });

  test("a project that turned global Runners off picks one of its own, and is told why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "uses=0&custom=1");

    await expect(
      picker(page, 0).getByTestId("runbook-step-0-runner-help"),
    ).toHaveText(
      "This project does not use global Runners: pick one of your Runners for this step.",
    );
    const options: Locator = await openPicker(page, 0);
    await expect(options).toHaveCount(2);
    await expect(options.nth(0)).toHaveText("prod-eu-west-1 · Connected");
    await expect(options.nth(1)).toContainText(
      "This project does not use global Runners.",
    );
    await expect(options.nth(1)).toHaveAttribute("aria-disabled", "true");

    await openSteps(page, "uses=0&custom=0");
    await expect(
      page.getByTestId("runbook-step-0-runner-nothing-to-pick"),
    ).toHaveText(
      "This project does not use global Runners. Add a Runner of your own under Runbooks › Runners, or turn global Runners on there.",
    );
  });

  test("on a server with no global Runner, a JavaScript step picks one of the project's own", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "global=0&custom=1");

    await expect(picker(page, 0)).not.toContainText("Global Runner");
    await expect(await openPicker(page, 0)).toHaveText([
      "prod-eu-west-1 · Connected",
    ]);
  });

  test("a JavaScript step on Global Runner offers the 5 minutes it gets, and says a longer timeout is cut short", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2");

    const step: Locator = page
      .locator("[data-rbd-draggable-id]")
      .filter({ has: picker(page, 0) });
    await expect(step).toContainText("Allowed range: 1–300 seconds.");

    // The timeouts are under the step's More fields, which openSteps opened.
    const timeout: Locator = step.getByLabel(EXECUTION_TIMEOUT_LABEL);
    await timeout.fill("600");
    await expect(step).toContainText("Maximum is 300 seconds (5 minutes).");
    await expect(step).toContainText(
      "Values outside the range are clamped when the step runs.",
    );

    // On one of the project's own Runners, the step may run for an hour.
    await (await openPicker(page, 0))
      .filter({ hasText: "prod-eu-west-1" })
      .click();
    await expect(step).toContainText("Allowed range: 1–3600 seconds.");
    await expect(step).not.toContainText("Maximum is 300 seconds");
  });

  test("a step with nothing to pick links to Runbooks › Runners in a new tab, and a Runner added there is offered on coming back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=0");

    const box: Locator = page.getByTestId(
      "runbook-step-1-runner-nothing-to-pick",
    );
    const link: Locator = box.getByRole("link", { name: "Runbooks › Runners" });
    await expect(link).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/runbooks/runners`,
    );
    await expect(link).toHaveAttribute("target", "_blank");

    // A Runner is added in the other tab; the person comes back to this one.
    await page.evaluate((): void => {
      (
        window as unknown as { __fixture: { addCustomRunner: () => void } }
      ).__fixture.addCustomRunner();
      window.dispatchEvent(new Event("focus"));
    });

    await expect(box).toHaveCount(0);
    const options: Locator = await openPicker(page, 1);
    await expect(options).toHaveCount(2);
    await expect(options.nth(0)).toHaveText("new-runner · Connected");
    await expect(options.nth(1)).toHaveAttribute("aria-disabled", "true");
    // Nothing was saved behind the person's back.
    expect((await recorded(page)).updates).toEqual([]);
  });

  test("while no global Runner is connected, a step on Global Runner says it fails if none picks it up", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "gstatus=disconnected");

    await expect(picker(page, 0)).toContainText("Global Runner · Disconnected");
    await expect(
      page.getByTestId("runbook-step-0-runner-global-waiting"),
    ).toHaveText(
      "No global Runner is connected right now. The step fails if none picks it up within its claim timeout.",
    );

    // Connected: no warning.
    await openSteps(page, "");
    await expect(picker(page, 0)).toContainText(GLOBAL_CHOICE);
    await expect(
      page.getByTestId("runbook-step-0-runner-global-waiting"),
    ).toHaveCount(0);
  });
});

test.describe("each step's Runner, under its More fields", () => {
  async function stepsOpened(page: Page, search: string): Promise<void> {
    await page.goto(`${STEPS_PAGE}?page=steps${search ? `&${search}` : ""}`);
    for (const title of [
      "Look up the status page",
      "Restart the web service",
    ]) {
      const toggle: Locator = page
        .getByTestId("runbook-step-header")
        .filter({ hasText: title })
        .getByRole("button", { expanded: false });
      if ((await toggle.count()) > 0) {
        await toggle.first().click();
      }
    }
  }

  for (const width of [1280, 390]) {
    for (const theme of ["light", "dark"]) {
      test(`${width}px, ${theme}: a JavaScript step's Runner is folded and named; a Bash step that needs one opens on it`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({
          width,
          height: width === 390 ? 844 : 900,
        });
        await stepsOpened(
          page,
          `custom=2${theme === "dark" ? "&theme=dark" : ""}`,
        );

        // The JavaScript step runs on Global Runner: folded, its line says so.
        await expect(moreFields(page, 0)).toHaveAttribute(
          "data-collapsed",
          "true",
        );
        await expect(foldedRunner(page, 0)).toHaveText("Runner: Global Runner");
        await expect(picker(page, 0)).toBeHidden();

        // The Bash step needs a Runner: its fold starts open, on the Runner.
        await expect(moreFields(page, 1)).toHaveAttribute(
          "data-collapsed",
          "false",
        );
        await expect(picker(page, 1)).toBeVisible();
        await expect(
          picker(page, 1).getByTestId("runbook-step-1-runner-help"),
        ).toContainText("the Global Runner runs JavaScript steps only");

        await expectNoSidewaysScroll(page);
        await screenshot(page, `steps-runner-in-more-fields-${width}-${theme}`);

        // The open menu fits the screen, the Global Runner last and not open.
        const options: Locator = await openPicker(page, 1);
        await expect(options.last()).toHaveAttribute("aria-disabled", "true");
        for (const index of [0, 1, 2]) {
          const box: { x: number; width: number } | null = await options
            .nth(index)
            .boundingBox();
          expect(box).not.toBeNull();
          expect(box!.x).toBeGreaterThanOrEqual(0);
          expect(box!.x + box!.width).toBeLessThanOrEqual(width);
        }
        await screenshot(page, `steps-bash-picker-${width}-${theme}`);
      });
    }
  }

  test("picking a Runner for the Bash step names it on its folded line, and Save sends it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await stepsOpened(page, "custom=2");

    await (await openPicker(page, 1))
      .filter({ hasText: "prod-eu-west-1" })
      .click();
    await moreFields(page, 1).getByTestId("folded-section-header").click();
    await expect(foldedRunner(page, 1)).toHaveText("Runner: prod-eu-west-1");

    const saved: Array<SavedStep> = await saveSteps(page);
    expect(
      saved.map((step: SavedStep) => {
        return step.config.agentId;
      }),
    ).toEqual(["", PROD_RUNNER_ID]);
  });
});

test.describe("a project with a default Runner", () => {
  test("a step that picked no Runner runs on it - the Bash step too - and each says so, folded", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${STEPS_PAGE}?page=steps&custom=2&default=1`);
    const headers: Locator = page.getByTestId("runbook-step-header");
    await expect(headers).toHaveCount(2);

    await expect(headers.nth(0)).toContainText("JavaScript on prod-eu-west-1");
    await expect(headers.nth(1)).toContainText("Bash script on prod-eu-west-1");
    await screenshot(page, "steps-default-folded");
  });

  test("the picker offers the default first, then the Global Runner; picking it stores 'global', and the rest keep following the default", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2&default=1");

    await expect(picker(page, 0)).toContainText(
      "prod-eu-west-1 · Project default · Connected",
    );
    const options: Locator = await openPicker(page, 0);
    await expect(options).toHaveCount(3);
    await expect(options.nth(0)).toHaveText(
      "prod-eu-west-1 · Project default · Connected",
    );
    await expect(options.nth(1)).toContainText(GLOBAL_CHOICE);
    await expect(options.nth(2)).toHaveText("office-runner · Disconnected");
    await screenshot(page, "steps-default-picker");

    await options.nth(1).click();
    await expect(picker(page, 0)).toContainText(GLOBAL_CHOICE);

    const saved: Array<SavedStep> = await saveSteps(page);
    expect(
      saved.map((step: SavedStep) => {
        return step.config.agentId;
      }),
    ).toEqual(["global", ""]);
  });

  test("a Bash step is shown the default first and the Global Runner last, not open", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2&default=1");

    const options: Locator = await openPicker(page, 1);
    await expect(options).toHaveCount(3);
    await expect(options.nth(0)).toHaveText(
      "prod-eu-west-1 · Project default · Connected",
    );
    await expect(options.nth(2)).toHaveAttribute("aria-disabled", "true");
  });

  test("a default that is not connected is said so on the line, and in the fold", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${STEPS_PAGE}?page=steps&custom=2&default=2`);
    await page
      .getByTestId("runbook-step-header")
      .filter({ hasText: "Look up the status page" })
      .getByRole("button", { expanded: false })
      .click();

    await expect(foldedRunner(page, 0)).toHaveText(
      "Runner: office-runner · Disconnected",
    );

    await openMoreFields(page, 0);
    await expect(
      page.getByTestId("runbook-step-0-runner-runner-waiting"),
    ).toHaveText(
      "office-runner is not connected right now. The step fails if this Runner does not pick it up within its claim timeout.",
    );
  });

  test("Runbooks → Runners says which Runner is the default, and Set as Project Default moves it after asking", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "custom=2&default=1");

    const customCard: Locator = card(page, "Custom Runners");
    const prodRow: Locator = customCard
      .locator("tr")
      .filter({ hasText: "prod-eu-west-1" });
    const officeRow: Locator = customCard
      .locator("tr")
      .filter({ hasText: "office-runner" });

    await expect(prodRow.getByTestId("runner-project-default-pill")).toHaveText(
      "Project default",
    );
    await expect(
      officeRow.getByTestId("runner-project-default-pill"),
    ).toHaveCount(0);
    await screenshot(page, "runners-default-pill");

    await officeRow.getByTestId("row-actions-more-button").click();
    await page
      .getByRole("menuitem", { name: "Set as Project Default" })
      .click();

    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog).toContainText(
      "Make office-runner the project default?",
    );
    await expect(dialog.getByTestId("confirm-modal-description")).toHaveText(
      "Runbook steps and code repositories that pick no Runner will run on it instead of prod-eu-west-1.",
    );
    // Not connected: a warning of its own, under what moves.
    await expect(
      dialog.getByTestId("project-default-not-connected-warning"),
    ).toHaveText(
      "office-runner is not connected right now, so the steps that run on it fail until it is.",
    );
    await screenshot(page, "runners-make-default-dialog");

    await dialog.getByRole("button", { name: "Make Project Default" }).click();
    await expect(dialog).toBeHidden();

    expect((await recorded(page)).updates).toEqual([
      {
        model: "Runner",
        id: OFFICE_RUNNER_ID,
        data: { isProjectDefault: true },
      },
    ]);
    await expect(
      officeRow.getByTestId("runner-project-default-pill"),
    ).toHaveText("Project default");
    await expect(
      prodRow.getByTestId("runner-project-default-pill"),
    ).toHaveCount(0);
  });

  test("Stop Using as Project Default asks, then clears it; the card says one can be made again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "custom=2&default=1");

    await card(page, "Custom Runners")
      .locator("tr")
      .filter({ hasText: "prod-eu-west-1" })
      .getByTestId("row-actions-more-button")
      .click();
    await page
      .getByRole("menuitem", { name: "Stop Using as Project Default" })
      .click();

    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog).toContainText(
      "Stop using prod-eu-west-1 as the project default?",
    );
    await dialog.getByRole("button", { name: "Stop Using as Default" }).click();
    await expect(dialog).toBeHidden();

    expect((await recorded(page)).updates).toEqual([
      {
        model: "Runner",
        id: PROD_RUNNER_ID,
        data: { isProjectDefault: false },
      },
    ]);
    await expect(page.getByTestId("project-default-runner-hint")).toBeVisible();
  });

  test("a Runner with Runs Runbooks off cannot be made the default: the action is locked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "custom=2&norunbooks=1");

    await card(page, "Custom Runners")
      .locator("tr")
      .filter({ hasText: "office-runner" })
      .getByTestId("row-actions-more-button")
      .click();
    await expect(
      page.getByRole("menuitem", { name: "Set as Project Default" }),
    ).toHaveAttribute("aria-disabled", "true");
  });

  test("a Runner's own page: the Project Default card's switch asks, then makes it the default", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=2`);

    const control: Locator = page.getByTestId("runner-project-default-switch");
    await expect(control).toHaveAttribute("aria-checked", "false");
    await expect(card(page, "Project Default")).toContainText(
      "The project's default Runner runs the runbook steps and the code repositories that pick no Runner of their own, in place of the Global Runner.",
    );
    // After what the Runner is and how it is doing, before its setup command.
    const titles: Array<string> = await headings(page).allInnerTexts();
    expect(titles.indexOf("Runner Status")).toBeGreaterThan(
      titles.indexOf("Runner Details"),
    );
    expect(titles.indexOf("Project Default")).toBeGreaterThan(
      titles.indexOf("Runner Status"),
    );
    expect(titles.indexOf("Setup Instructions")).toBeGreaterThan(
      titles.indexOf("Project Default"),
    );
    await screenshot(page, "runner-page-project-default");

    await control.click();
    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog).toContainText(
      "Make prod-eu-west-1 the project default?",
    );
    await dialog.getByRole("button", { name: "Make Project Default" }).click();

    await expect(control).toHaveAttribute("aria-checked", "true");
    expect((await recorded(page)).updates).toEqual([
      {
        model: "Runner",
        id: PROD_RUNNER_ID,
        data: { isProjectDefault: true },
      },
    ]);
  });

  test("while another Runner is the default, a Runner's page names it, and making this one the default warns it is not connected", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(
      `${OFFICE_RUNNER_PAGE}?page=runner&runner=2&custom=2&default=1`,
    );

    const projectDefault: Locator = card(page, "Project Default");
    const control: Locator = page.getByTestId("runner-project-default-switch");
    await expect(control).toHaveAttribute("aria-checked", "false");
    await expect(projectDefault).toContainText(
      "Runbook steps and code repositories that pick no Runner run on prod-eu-west-1, the project default.",
    );

    await control.click();
    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog.getByTestId("confirm-modal-description")).toHaveText(
      "Runbook steps and code repositories that pick no Runner will run on it instead of prod-eu-west-1.",
    );
    await expect(
      dialog.getByTestId("runner-project-default-switch-confirm-warning"),
    ).toHaveText(
      "office-runner is not connected right now, so the steps that run on it fail until it is.",
    );
    await screenshot(page, "runner-page-make-default-dialog");

    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await expect(control).toHaveAttribute("aria-checked", "false");
    expect((await recorded(page)).updates).toEqual([]);
  });

  test("a Runner with Runs Runbooks off: its page's switch is locked, and its line says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(
      `${OFFICE_RUNNER_PAGE}?page=runner&runner=2&custom=2&norunbooks=1`,
    );

    const control: Locator = page.getByTestId("runner-project-default-switch");
    await expect(control).toHaveAttribute("aria-disabled", "true");
    // Said where it is read, not only in the tooltip a phone never shows.
    await expect(card(page, "Project Default")).toContainText(
      "This Runner does not run runbooks. Turn on Runs Runbooks for it first.",
    );

    await control.click({ force: true });
    await expect(page.getByTestId("modal")).toHaveCount(0);
    expect((await recorded(page)).updates).toEqual([]);
    await screenshot(page, "runner-page-project-default-locked");
  });

  test("a long name ends in an ellipsis of its own in the list, its pill under it, and the row shows it in full under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    const longName: string =
      "production-eu-west-1-bastion-primary-runner-for-databases";
    await openRunners(page, "custom=2&default=1&longname=1");

    const name: Locator = card(page, "Custom Runners")
      .getByTestId("runner-name")
      .filter({ hasText: longName });
    await expect(name).toHaveText(longName);

    const drawn: { isCutShort: boolean; textOverflow: string } =
      await name.evaluate(
        (element: Element): { isCutShort: boolean; textOverflow: string } => {
          return {
            isCutShort: element.scrollWidth > element.clientWidth,
            textOverflow: window.getComputedStyle(element).textOverflow,
          };
        },
      );
    expect(drawn).toEqual({ isCutShort: true, textOverflow: "ellipsis" });

    // The pill is not pushed off the cell by the name: it starts under it.
    const [nameBox, pillBox] = await boxesInOneFrame([
      name,
      card(page, "Custom Runners").getByTestId("runner-project-default-pill"),
    ]);
    expect(nameBox).not.toBeNull();
    expect(pillBox).not.toBeNull();
    expect(pillBox!.y).toBeGreaterThanOrEqual(nameBox!.y + nameBox!.height);
    expect(Math.abs(pillBox!.x - nameBox!.x)).toBeLessThanOrEqual(1);

    // Pointed at, the cell names the Runner in full.
    await name.hover();
    await expect
      .poll(async (): Promise<string> => {
        return (await name.locator("xpath=../..").getAttribute("title")) || "";
      })
      .toContain(longName);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "runners-default-long-name");
  });

  test("a phone, dark: the default's pill and the Runners list stay on the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openRunners(page, "custom=2&default=1&theme=dark");

    await expect(
      page.getByTestId("runner-project-default-pill").first(),
    ).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "phone-dark-runners-default");
  });
});

test.describe("the line under each folded step says where it runs", () => {
  async function foldedSteps(page: Page, search: string): Promise<Locator> {
    await page.goto(`${STEPS_PAGE}?page=steps${search ? `&${search}` : ""}`);
    const headers: Locator = page.getByTestId("runbook-step-header");
    await expect(headers).toHaveCount(2);
    return headers;
  }

  test("a JavaScript step on Global Runner, and a Bash step that still needs a Runner", async ({
    page,
  }: {
    page: Page;
  }) => {
    const headers: Locator = await foldedSteps(page, "custom=2");

    await expect(headers.nth(0)).toContainText("JavaScript on Global Runner");
    await expect(headers.nth(1)).toContainText("Bash script, needs a Runner");
    await expect(page.getByText(OLD_FOLDED_LINE)).toHaveCount(0);
    await screenshot(page, "steps-folded");
  });

  test("picking one of the project's own names it when the step is folded again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSteps(page, "custom=2");

    await (await openPicker(page, 0))
      .filter({ hasText: "prod-eu-west-1" })
      .click();
    await page
      .getByTestId("runbook-step-header")
      .filter({ hasText: "Look up the status page" })
      .getByRole("button", { expanded: true })
      .click();

    await expect(
      page
        .getByTestId("runbook-step-header")
        .filter({ hasText: "Look up the status page" }),
    ).toContainText("JavaScript on prod-eu-west-1");
  });

  test("a project that turned global Runners off: the JavaScript step needs a Runner too", async ({
    page,
  }: {
    page: Page;
  }) => {
    const headers: Locator = await foldedSteps(page, "uses=0&custom=1");

    await expect(headers.nth(0)).toContainText("JavaScript, needs a Runner");
  });

  test("in German, the line is said in German", async ({
    page,
  }: {
    page: Page;
  }) => {
    const headers: Locator = await foldedSteps(page, "lang=de&custom=1");

    await expect(headers.nth(0)).toContainText(
      GERMAN["JavaScript on {{runner}}"]!.replace(
        "{{runner}}",
        GERMAN["Global Runner"]!,
      ),
    );
    await expect(headers.nth(1)).toContainText(
      GERMAN["Bash script, needs a Runner"]!,
    );
  });
});

test.describe("which secret variables global Runners may use", () => {
  async function createSecret(page: Page, search: string): Promise<Locator> {
    await page.goto(`${VARIABLES_PAGE}?page=variables&${search}`);
    await page.getByRole("button", { name: "Create Variable" }).first().click();
    const modal: Locator = page.getByTestId("modal");
    await expect(modal).toBeVisible();
    await modal.getByPlaceholder("PROD_DB_SSH_KEY").fill("WEBHOOK_TOKEN");
    await modal
      .getByPlaceholder("A password, a token, a private key or a kubeconfig")
      .fill("a-token-for-the-webhook");
    await modal.getByTestId("modal-footer-next-button").click();
    return modal;
  }

  test("the list says which secrets global Runners may use, and a new one starts usable by them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${VARIABLES_PAGE}?page=variables&custom=1`);
    const table: Locator = page.getByTestId("card");
    await expect(
      table.getByRole("row").filter({ hasText: "STATUSPAGE_TOKEN" }),
    ).toContainText("Global Runners");
    await expect(
      table.getByRole("row").filter({ hasText: "DB_PASSWORD" }),
    ).not.toContainText("Global Runners");

    const modal: Locator = await createSecret(page, "custom=1");
    const globalSwitch: Locator = modal.getByRole("switch", {
      name: /Global Runners can use it/,
    });
    await expect(globalSwitch).toHaveAttribute("aria-checked", "true");
    await expect(modal).toContainText(
      "Steps of this project that run on a global Runner get this secret. Steps of other projects never do.",
    );
    await expect(modal).toContainText("Your Runners that can use it");
    await screenshot(page, "secret-access-step");

    await modal.getByTestId("modal-footer-submit-button").click();
    await expect
      .poll(async (): Promise<number> => {
        return (await recorded(page)).creates.length;
      })
      .toBe(1);
    const created: Recorded["creates"][number] = (await recorded(page))
      .creates[0]!;
    expect(created.model).toBe("RunbookVariable");
    expect(created.data["isSecret"]).toBe(true);
    expect(created.data["isAvailableToGlobalRunners"]).toBe(true);
  });

  test("in a project that turned global Runners off, a new secret starts closed to them", async ({
    page,
  }: {
    page: Page;
  }) => {
    const modal: Locator = await createSecret(page, "uses=0&custom=1");

    await expect(
      modal.getByRole("switch", { name: /Global Runners can use it/ }),
    ).toHaveAttribute("aria-checked", "false");
  });

  test("on a server with no global Runner, nobody is asked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${VARIABLES_PAGE}?page=variables&global=0&custom=1`);
    await expect(
      page.getByRole("columnheader", { name: "Runners" }),
    ).toBeVisible();

    const modal: Locator = await createSecret(page, "global=0&custom=1");
    await expect(modal).toContainText("Your Runners that can use it");
    await expect(
      modal.getByRole("switch", { name: /Global Runners can use it/ }),
    ).toHaveCount(0);
  });
});

/*
 * The maintainer's ask: "Remove Runs AI Code Fixes from here, and in the
 * Code Repo section, we should be able to select a runner to run from (if
 * not selected, it will run on global runner)." A Runner says no more
 * than what it may run; the repositories that pick it are listed on its
 * page, each linked to the repository's settings in Code, where the pick
 * is made.
 */
test.describe("a Runner and AI code fixes", () => {
  test("Create Runner asks what the Runner may run, and AI code fixes are not one of its switches", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page);
    await card(page, "Custom Runners")
      .getByRole("button", { name: "Create Runner" })
      .first()
      .click();

    const modal: Locator = page.getByTestId("modal");
    await expect(modal).toBeVisible();
    await modal
      .getByRole("textbox", { name: /Name/ })
      .first()
      .fill("db-runner");

    /*
     * One page: what the Runner may run is folded under More fields, and
     * nothing is about AI - a code repository picks its Runner in Code, and
     * an auto remediation rule picks the Runner OneUptime AI runs its
     * commands on.
     */
    await expect(modal.getByTestId("modal-footer-next-button")).toHaveCount(0);
    await modal
      .getByRole("button", { name: "More fields", exact: true })
      .click();
    await expect(
      modal.getByRole("switch", { name: /^Runs Runbooks/ }),
    ).toBeChecked();
    await expect(modal).not.toContainText("Runs AI Remediation Commands");
    await expect(modal).not.toContainText("Runs AI Code Fixes");
    await expect(modal).not.toContainText("pull requests");
    await screenshot(page, "create-runner-more-fields");

    await modal.getByTestId("modal-footer-submit-button").click();
    await expect
      .poll(async (): Promise<number> => {
        return (await recorded(page)).creates.length;
      })
      .toBe(1);

    const created: Recorded["creates"][number] = (await recorded(page))
      .creates[0]!;
    expect(created.model).toBe("Runner");
    expect(created.data["name"]).toBe("db-runner");
    expect(created.data["canRunRunbooks"]).toBe(true);
    expect(Object.keys(created.data)).not.toContain("canRunCodeFixTasks");
    // OneUptime sets it when a rule or a cluster picks the Runner.
    expect(Object.keys(created.data)).not.toContain("canRunAiCommands");
  });

  test("the Runners list shows no AI code fix capability", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "custom=2");

    const customCard: Locator = card(page, "Custom Runners");
    await expect(customCard.locator("tbody tr")).toHaveCount(2);
    await expect(customCard).toContainText("Runbooks");
    await expect(customCard).not.toContainText("AI code fixes");
  });

  /*
   * Where the "Runs AI Code Fixes" switch was: Runner Details lists the
   * code repositories that pick the Runner, after what it may run - not a
   * card of its own between Runner Status and the setup command.
   */
  test("a Runner's details list the code repositories that pick it, each linked to its Runner setting in Code", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1`);

    const details: Locator = card(page, "Runner Details");
    const repositories: Locator = details.getByTestId(
      "runner-code-repositories",
    );
    await expect(repositories).toBeVisible();
    await expect(details).toContainText("Code Repositories");
    const link: Locator = repositories.getByRole("link", {
      name: "checkout-service",
    });
    // The repository's Settings, opened on its Runner (under More settings).
    await expect(link).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/code/repositories/${CHECKOUT_REPOSITORY_ID}/settings#runner`,
    );
    /*
     * A repository that picks no Runner follows the project's default
     * Runner, and this one is not the default: not listed.
     */
    await expect(repositories).not.toContainText("web-app");
    await expect(repositories).not.toContainText("docs-site");

    // The row comes after what the Runner may run, and before its labels.
    const text: string = (await details.innerText()).replace(
      WHITE_SPACE_RUNS,
      " ",
    );
    const runsRunbooks: number = text.indexOf("Runs Runbooks");
    const row: number = text.indexOf("Code Repositories");
    const labels: number = text.indexOf("Labels");
    expect(runsRunbooks).toBeGreaterThan(-1);
    expect(row).toBeGreaterThan(runsRunbooks);
    expect(labels).toBeGreaterThan(row);
    // No switch for OneUptime AI's commands: a rule picks the Runner.
    expect(text).not.toContain("Runs AI Remediation Commands");

    // Not a card of its own any more.
    await expect(card(page, "Code Repositories")).toHaveCount(0);
    // The Runner's details say what it may run, and nothing about code fixes.
    await expect(details).toContainText("Runs Runbooks");
    await expect(details).not.toContainText("Runs AI Code Fixes");
    await screenshot(page, "runner-code-repositories");
  });

  /*
   * The project's default Runner also works in every code repository that
   * picks none (Common/Types/Runner/CodeRepositoryRunner), so its details
   * list those too - but not one that picked the Global Runner itself.
   */
  test("the project's default Runner lists the repositories that pick it and the ones that follow the default, not one that picked Global Runner", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1&default=1`);

    const repositories: Locator = card(page, "Runner Details").getByTestId(
      "runner-code-repositories",
    );
    await expect(repositories).toBeVisible();

    for (const [name, id] of [
      ["checkout-service", CHECKOUT_REPOSITORY_ID],
      ["web-app", WEB_APP_REPOSITORY_ID],
    ] as Array<[string, string]>) {
      await expect(repositories.getByRole("link", { name })).toHaveAttribute(
        "href",
        `/dashboard/${PROJECT_ID}/code/repositories/${id}/settings#runner`,
      );
    }

    await expect(repositories).not.toContainText("docs-site");
    // By name, as a Runner's page lists them.
    expect(
      (await repositories.getByRole("link").allInnerTexts()).map(
        (text: string): string => {
          return text.trim();
        },
      ),
    ).toEqual(["checkout-service", "web-app"]);
    await screenshot(page, "runner-code-repositories-default");
  });

  test("no repository picks it: one short line says so, and where a repository picks its Runner", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1&picks=0`);

    const details: Locator = card(page, "Runner Details");
    await expect(
      details.getByTestId("runner-code-repositories-empty"),
    ).toHaveText(
      "None. A repository picks its Runner in its settings in Code.",
    );
    await expect(details.getByTestId("runner-code-repositories")).toHaveCount(
      0,
    );
  });

  /*
   * A Runner whose host turned AI code fixes off (it says so on every
   * heartbeat) gets none of the work of the repositories that pick it: its
   * page says so under them, in amber, in the words their own Runner
   * settings use - the setting drawn as code that breaks only after its
   * underscores, so a phone never splits a word of it.
   */
  test("a Runner whose host turned AI code fixes off says so under the code repositories that pick it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1&fix=0`);

    const details: Locator = card(page, "Runner Details");
    const repositories: Locator = details.getByTestId(
      "runner-code-repositories",
    );
    const line: Locator = details.getByTestId(
      "runner-code-repositories-takes-no-code-fixes",
    );
    await expect(line).toHaveText(
      "This Runner takes no AI code fixes: ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false is set on its host. Remove that setting and restart the Runner, or pick another Runner.",
    );
    await expect(line).toHaveCSS("color", "rgb(180, 83, 9)");
    const setting: Locator = line.getByTestId("runner-code-fixes-off-setting");
    await expect(setting).toHaveText(
      "ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false",
    );

    // Under the repositories it is about, which stay linked.
    await expect(
      repositories.getByRole("link", { name: "checkout-service" }),
    ).toBeVisible();
    const [listBox, lineBox] = await boxesInOneFrame([repositories, line]);
    expect(listBox).not.toBeNull();
    expect(lineBox).not.toBeNull();
    expect(lineBox!.y).toBeGreaterThan(listBox!.y);
    await screenshot(page, "runner-takes-no-code-fixes");

    // On a phone: inside the card, each part of the setting whole.
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(line).toBeVisible();
    const linesPerPart: Array<number> = await setting
      .locator("span")
      .evaluateAll((parts: Array<Element>): Array<number> => {
        return parts.map((part: Element): number => {
          return part.getClientRects().length;
        });
      });
    expect(linesPerPart).toEqual([1, 1, 1, 1, 1]);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "runner-takes-no-code-fixes-phone");

    // No repository on it: nothing waits on it, so nothing more is said.
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1&fix=0&picks=0`);
    await expect(
      card(page, "Runner Details").getByTestId(
        "runner-code-repositories-empty",
      ),
    ).toBeVisible();
    await expect(
      page.getByTestId("runner-code-repositories-takes-no-code-fixes"),
    ).toHaveCount(0);

    // A Runner that takes them: nothing more either.
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1`);
    await expect(
      card(page, "Runner Details").getByTestId("runner-code-repositories"),
    ).toBeVisible();
    await expect(
      page.getByTestId("runner-code-repositories-takes-no-code-fixes"),
    ).toHaveCount(0);
  });

  /*
   * The AI rules that pick the Runner (AutoRemediationRule.runnerId), after
   * the code repositories in Runner Details: each linked to its lane's AI
   * settings at the AI Rules card, where its Runner is changed, with its
   * lane beside it. A rule that picks no Runner runs no command on it.
   */
  test("a Runner's details list the AI rules that pick it, each linked to where its Runner is changed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1`);

    const details: Locator = card(page, "Runner Details");
    const rules: Locator = details.getByTestId("runner-ai-rules");
    await expect(rules).toBeVisible();

    for (const [name, lane, path] of [
      ["Restart checkout", "Incidents", "incidents"],
      ["Fix database alerts", "Alerts", "alerts"],
    ] as Array<[string, string, string]>) {
      const item: Locator = rules.locator("li", { hasText: name });

      await expect(item.getByRole("link", { name })).toHaveAttribute(
        "href",
        `/dashboard/${PROJECT_ID}/${path}/ai/settings#AiRules`,
      );
      await expect(item.getByTestId("runner-ai-rules-lane")).toHaveText(lane);
    }

    await expect(rules).not.toContainText("Investigate everything");

    // The row comes after the code repositories, and before the labels.
    const text: string = (await details.innerText()).replace(
      WHITE_SPACE_RUNS,
      " ",
    );
    const repositories: number = text.indexOf("Code Repositories");
    const row: number = text.indexOf("AI Rules");
    const labels: number = text.indexOf("Labels");
    expect(repositories).toBeGreaterThan(-1);
    expect(row).toBeGreaterThan(repositories);
    expect(labels).toBeGreaterThan(row);

    await screenshot(page, "runner-ai-rules");
  });

  test("no AI rule picks it: one short line says so, and where a rule picks its Runner", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1&picks=0`);

    const details: Locator = card(page, "Runner Details");
    await expect(details.getByTestId("runner-ai-rules-empty")).toHaveText(
      "None. An AI rule picks its Runner in its More fields, on Incidents › AI › Settings or Alerts › AI › Settings.",
    );
    await expect(details.getByTestId("runner-ai-rules")).toHaveCount(0);
  });

  test("a reader who may not read AI rules gets no row for them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1&airules=denied`);

    const details: Locator = card(page, "Runner Details");
    // The repositories' row is there: the details have loaded.
    await expect(details.getByTestId("runner-code-repositories")).toBeVisible();
    await expect(details).not.toContainText("AI Rules");
    await expect(details.getByTestId("runner-ai-rules-empty")).toHaveCount(0);
  });

  test("on a phone, the AI rules wrap inside the card and nothing runs off the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1`);

    const rules: Locator = card(page, "Runner Details").getByTestId(
      "runner-ai-rules",
    );
    await expect(rules).toBeVisible();

    const box: { x: number; width: number } | null = await rules.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(390);
    await expectNoSidewaysScroll(page);

    await screenshot(page, "runner-ai-rules-phone");
  });

  /*
   * The setup command is the card's body, not its description: a card
   * hides its description below md, which left a phone with "Setup
   * Instructions" and nothing under it.
   */
  test("on a phone, Setup Instructions show the command", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${RUNNER_PAGE}?page=runner&custom=1`);

    const setup: Locator = card(page, "Setup Instructions");
    await expect(setup).toBeVisible();
    await expect(setup).toContainText("docker run --name oneuptime-runner");
    await expect(
      setup.getByText("docker run --name oneuptime-runner"),
    ).toBeVisible();
  });
});

test.describe("on every screen", () => {
  test("a phone: nothing runs off the screen, on Runners or in the picker", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openRunners(page);

    await expectNoSidewaysScroll(page);
    await expect(useGlobalRunnersSwitch(page)).toBeVisible();
    await screenshot(page, "phone-runners");

    await openSteps(page, "custom=2");
    await expectNoSidewaysScroll(page);
    const options: Locator = await openPicker(page, 0);
    const box: { x: number; width: number } | null = await options
      .first()
      .boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(390);
    await screenshot(page, "phone-picker");
  });

  test("dark mode draws the cards dark", async ({ page }: { page: Page }) => {
    await openRunners(page, "theme=dark");

    const background: string = await card(page, "Global Runners").evaluate(
      (element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    expect(background).not.toBe("rgb(255, 255, 255)");
    await screenshot(page, "dark-runners");
  });

  test("in German, the cards, the switch and the picker are said in German", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRunners(page, "lang=de");

    await expect(headings(page)).toHaveText([
      GERMAN["Global Runners"]!,
      GERMAN["Custom Runners"]!,
      GERMAN[SWITCH_CARD]!,
    ]);
    await expect(useGlobalRunnersSwitch(page)).toHaveAccessibleName(
      GERMAN["Use global Runners"]!,
    );
    await screenshot(page, "german-runners");

    await openSteps(page, "lang=de&custom=1");
    await expect(picker(page, 0)).toContainText(
      `${GERMAN["Global Runner"]} · ${GERMAN["Connected"]}`,
    );

    // The project's default Runner, tagged in German.
    await openSteps(page, "lang=de&custom=1&default=1");
    await expect(picker(page, 0)).toContainText(
      `prod-eu-west-1 · ${GERMAN["Project default"]} · ${GERMAN["Connected"]}`,
    );
  });
});

/*
 * "If there are no runners, it should use the global runner by default" -
 * the maintainer. In a project with no Runner of its own, each step's Runner
 * field as a person sees it, at 1280px and a phone's 390px, light and dark:
 * the JavaScript step on the Global Runner, saying what runs there; the Bash
 * step never on it - a shell is never run on a host every project shares -
 * saying it needs a Runner of your own, and where to add one. Nothing runs
 * off the screen, and the open menu fits it.
 */
test.describe("each step's Runner field in a project with no Runner of its own, at 1280px and 390px, light and dark", () => {
  for (const width of [1280, 390]) {
    for (const theme of ["light", "dark"]) {
      test(`${width}px, ${theme}`, async ({ page }: { page: Page }) => {
        await page.setViewportSize({ width, height: 900 });
        await openSteps(
          page,
          theme === "dark" ? "custom=0&theme=dark" : "custom=0",
        );
        if (theme === "dark") {
          await expect(page.locator("html")).toHaveClass(/dark/);
        }

        // The JavaScript step: on the Global Runner, with what it means.
        await expect(picker(page, 0)).toContainText(GLOBAL_CHOICE);
        await expect(
          picker(page, 0).getByTestId("runbook-step-0-runner-help"),
        ).toHaveText(GLOBAL_HELP);

        // The Bash step: one sentence instead of a box that offers it nothing.
        const needsOwn: Locator = page.getByTestId(
          "runbook-step-1-runner-nothing-to-pick",
        );
        await expect(needsOwn).toHaveText(
          "Bash steps run on a Runner of your own, inside your network: the Global Runner runs JavaScript steps only. Add one under Runbooks › Runners, then pick it here.",
        );
        await expect(
          needsOwn.getByRole("link", { name: "Runbooks › Runners" }),
        ).toHaveAttribute("target", "_blank");

        await expectNoSidewaysScroll(page);
        for (const field of [picker(page, 0), needsOwn]) {
          const box: { x: number; width: number } | null =
            await field.boundingBox();
          expect(box).not.toBeNull();
          expect(box!.x).toBeGreaterThanOrEqual(0);
          expect(box!.x + box!.width).toBeLessThanOrEqual(width);
        }
        await screenshot(page, `steps-no-runners-${width}-${theme}`);

        const options: Locator = await openPicker(page, 0);
        await expect(options).toHaveCount(1);
        await expect(options.first()).toContainText(GLOBAL_CHOICE_DESCRIPTION);
        const option: { x: number; width: number } | null = await options
          .first()
          .boundingBox();
        expect(option).not.toBeNull();
        expect(option!.x).toBeGreaterThanOrEqual(0);
        expect(option!.x + option!.width).toBeLessThanOrEqual(width);
        await screenshot(page, `steps-no-runners-menu-${width}-${theme}`);
      });
    }
  }
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German whole, parsed on every page load of every test. English is in the
 * bundle now, and each other language a chunk of its own, loaded only by a
 * page drawn in it (SuiteHelpers/FixtureLocales.js), built as the Dashboard
 * ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de"],
  address: (language: string): string => {
    return language === "en"
      ? RUNNERS_PAGE
      : `${RUNNERS_PAGE}?lang=${language}`;
  },
});
