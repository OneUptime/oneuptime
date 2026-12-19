import { expect, Locator, Page, test } from "@playwright/test";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";

/*
 * AI / LLM > Connect, end to end in a browser, on the real page
 * (LlmConnect/Fixture.js). The maintainer could not see how to connect
 * OpenAI, Anthropic or Azure Foundry, or how to watch what the company's
 * people ask AI tools, and asked for the product to be easier to
 * understand. What is pinned here is what a person sees and what is sent:
 * the three ways in, side by side at the top and each ticking itself, the
 * one picked shown under them, a provider account and a company AI tool
 * connected from their tiles with a test first, the privacy of what people
 * wrote, and the list's status and actions - at desktop and phone width, in
 * the dark theme and in Japanese.
 *
 * The screenshots under output/playwright/llm-connect-ui are for the people
 * who review the page.
 */

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/llm-connect-ui",
);

// Kanji, hiragana or katakana: words the Japanese locale translated.
const JAPANESE_SCRIPT: RegExp =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u;

const PROVIDER_ACCOUNTS: Array<string> = [
  "openai",
  "anthropic",
  "azure-openai",
  "aws-bedrock",
  "google-vertex-ai",
  "cursor",
];

// A Cursor Admin API key's shape: crsr_ and 64 hex characters.
const CURSOR_KEY: string = `crsr_${"e2e0".repeat(16)}`;

// The Cursor team of ?state=cursor (LlmConnect/Fixture.js).
const CURSOR_CONNECTION: string = "20000000-0000-4000-8000-000000000006";

const COMPANY_TOOLS: Array<string> = [
  "claude-enterprise",
  "microsoft-365-copilot",
];

interface FixtureState {
  creates: Array<Record<string, unknown>>;
  updates: Array<{ id: string; data: Record<string, unknown> }>;
  deletes: Array<string>;
  tests: Array<{ body: Record<string, unknown> }>;
  readNows: Array<string>;
  spanLists: Array<Record<string, unknown>>;
  setupChecks: Array<Record<string, unknown>>;
  metricUsages: Array<Record<string, unknown>>;
}

async function open(page: Page, query: string = ""): Promise<void> {
  await page.goto(`/?${query}`);
  await expect(page.getByTestId("fixture-page")).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
}

async function fixture(page: Page): Promise<FixtureState> {
  return await page.evaluate(() => {
    return JSON.parse(
      JSON.stringify(
        (window as unknown as { __llmConnectFixture: { state: unknown } })
          .__llmConnectFixture.state,
      ),
    );
  });
}

function way(page: Page, key: string): Locator {
  return page.getByTestId(`llm-connect-way-${key}`);
}

function panel(page: Page, key: string): Locator {
  return page.getByTestId(`llm-connect-panel-${key}`);
}

function dialog(page: Page): Locator {
  return page.getByTestId("modal");
}

function next(page: Page): Locator {
  return dialog(page).getByTestId("modal-footer-next-button");
}

function submit(page: Page): Locator {
  return dialog(page).getByTestId("modal-footer-submit-button");
}

/*
 * The whole page, or - with a dialog open - what the screen shows, since
 * a dialog stays put while the page under it scrolls.
 */
async function shoot(page: Page, name: string): Promise<void> {
  const project: string = test.info().project.name;
  const hasDialog: boolean = (await page.getByTestId("modal").count()) > 0;
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-${project}.png`),
    fullPage: !hasDialog,
  });
}

test.describe("the Connect page", () => {
  test("shows the three ways in, side by side, and opens on your apps", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    await expect(
      page.getByText("Connect AI to OneUptime", { exact: true }),
    ).toBeVisible();

    const tabs: Locator = page
      .getByRole("tablist", { name: "Ways to bring AI in" })
      .getByRole("tab");

    await expect(tabs).toHaveText([
      /^Your apps/,
      /^Your AI provider accounts/,
      /^Your company's AI tools/,
    ]);

    for (const key of ["apps", "providers", "tools"]) {
      await expect(way(page, key)).toHaveAttribute("data-done", "false");
      await expect(way(page, key)).toBeInViewport();
    }

    // Your apps is picked, and only its path shows.
    await expect(way(page, "apps")).toHaveAttribute("aria-selected", "true");
    await expect(panel(page, "apps")).toBeVisible();
    await expect(panel(page, "providers")).toBeHidden();
    await expect(panel(page, "tools")).toBeHidden();
    await expect(page.getByTestId("llm-apps-snippet-python")).toBeVisible();

    // Nothing works yet, so no budget is suggested.
    await expect(page.getByTestId("llm-connect-budget-hint")).toHaveCount(0);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-empty");
  });

  test("the provider accounts: six tiles, with the way to connect each", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    await way(page, "providers").click();

    await expect(way(page, "providers")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(panel(page, "apps")).toBeHidden();

    for (const provider of PROVIDER_ACCOUNTS) {
      await expect(
        panel(page, "providers").getByTestId(`llm-connection-tile-${provider}`),
      ).toBeVisible();
    }
    await expect(
      panel(page, "providers").locator('[data-testid^="llm-connection-tile-"]'),
    ).toHaveCount(PROVIDER_ACCOUNTS.length);

    // The way picked is in the address, so a link opens it.
    expect(new URL(page.url()).searchParams.get("way")).toBe("providers");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-providers");
  });

  test("the company AI tools: two tiles, telling your people, and the tools with no API folded", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=tools");

    await expect(way(page, "tools")).toHaveAttribute("aria-selected", "true");

    for (const tool of COMPANY_TOOLS) {
      await expect(
        page.getByTestId(`llm-connection-tile-${tool}`),
      ).toBeVisible();
    }

    await expect(
      panel(page, "tools").getByTestId("llm-tell-your-people"),
    ).toBeVisible();

    // The tools with no connector say what to do instead, a click away.
    const others: Locator = page.getByTestId("llm-other-ai-tools");

    await expect(others).not.toHaveAttribute("open", "");
    await page.getByTestId("llm-other-ai-tools-summary").click();

    for (const tool of [
      "cursor",
      "chatgpt-enterprise",
      "gemini",
      "coding-assistants",
      "self-hosted-chat",
    ]) {
      await expect(
        panel(page, "tools").getByTestId(`llm-other-ai-tool-${tool}`),
      ).toBeVisible();
    }

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-tools");
  });

  test("ticks itself from what is true", async ({ page }: { page: Page }) => {
    await open(page, "state=done");

    await expect(page.getByTestId("llm-connect-way-apps-receiving")).toHaveText(
      "Receiving AI calls",
    );
    await expect(
      page.getByTestId("llm-connect-way-providers-connected"),
    ).toHaveText("Connected (2)");
    // Foundry East's last read failed.
    await expect(
      page.getByTestId("llm-connect-way-providers-failing"),
    ).toHaveText("Not working");
    await expect(
      page.getByTestId("llm-connect-way-tools-connected"),
    ).toHaveText("Connected");

    // An app's AI calls: the company tool's own service is left out.
    const state: FixtureState = await fixture(page);
    expect(JSON.stringify(state.spanLists[0])).toContain(
      "30000000-0000-4000-8000-000000000009",
    );

    // A budget is set: nothing more to suggest.
    await expect(page.getByTestId("llm-connect-budget-hint")).toHaveCount(0);
    await shoot(page, "connect-done");
  });

  test("once something works, a daily budget is the next step", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected");

    await expect(page.getByTestId("llm-connect-budget-hint")).toBeVisible();
    await expect(page.getByTestId("llm-connect-budget-open")).toHaveText(
      /Open Budgets/,
    );
  });

  test("a tap on a way brings its path into view", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    await way(page, "tools").click();

    await expect(
      page.getByTestId("llm-connection-tile-claude-enterprise"),
    ).toBeInViewport();
  });

  test("arrow keys move along the ways", async ({ page }: { page: Page }) => {
    await open(page);

    await way(page, "apps").focus();
    await page.keyboard.press("ArrowRight");

    await expect(way(page, "providers")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(way(page, "providers")).toBeFocused();

    await page.keyboard.press("End");
    await expect(way(page, "tools")).toHaveAttribute("aria-selected", "true");
  });

  test("the snippet carries the project's endpoint and the key picked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    const python: Locator = page.getByTestId("llm-apps-snippet-python");
    await expect(python).toContainText("Traceloop.init(");
    await expect(python).toContainText("http://localhost/otlp");
    await expect(python).toContainText("50000000-0000-4000-8000-000000000001");

    await page.getByTestId("llm-apps-snippet-tab-otel").click();
    await expect(page.getByTestId("llm-apps-snippet-otel")).toContainText(
      "OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true",
    );

    await page.getByTestId("llm-apps-snippet-tab-gateway").click();
    await expect(page.getByTestId("llm-apps-snippet-gateway")).toContainText(
      'callbacks: ["otel"]',
    );
    await expect(page.getByTestId("llm-apps-snippet-gateway")).toContainText(
      "http://localhost/otlp/v1/traces",
    );
  });
});

test.describe("connecting a provider account", () => {
  test("OpenAI: where the key comes from, the key, a test, and what is saved", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers");

    await page.getByTestId("llm-connection-tile-openai").click();
    await expect(dialog(page)).toBeVisible();
    await expect(dialog(page)).toContainText("Connect OpenAI");
    // What arrives, under the title.
    await expect(dialog(page).getByTestId("modal-description")).toHaveText(
      "Tokens, requests and cost by day, model, project, API key and person.",
    );

    // Credentials first: where the key comes from, right above it.
    const hint: Locator = dialog(page).getByTestId(
      "llm-connection-credentials-hint",
    );
    await expect(hint).toContainText("Create an admin key");
    await expect(hint).toContainText("OneUptime only reads usage and cost.");
    await expect(
      dialog(page).getByTestId("llm-connection-guide-link"),
    ).toHaveAttribute(
      "href",
      /\/docs\/telemetry\/ai-provider-accounts#openai$/,
    );
    const key: Locator = dialog(page).getByPlaceholder("sk-admin-...");
    await expect(key).toBeVisible();
    await shoot(page, "connect-openai-credentials");

    await key.fill("sk-admin-e2e-test-key-0000000000000001");

    await next(page).click();
    await expect(
      dialog(page).getByTestId("llm-connection-test-panel"),
    ).toBeVisible();
    await dialog(page).getByTestId("llm-connection-test-button").click();

    const passed: Locator = dialog(page).getByTestId(
      "llm-connection-test-pass",
    );
    await expect(passed).toBeVisible();
    // "It works": nothing is connected until Connect is pressed.
    await expect(passed).toContainText(
      "It works. Here is what the account used in the last 7 days.",
    );
    await expect(passed).toContainText("$182.40");
    await expect(passed).toContainText("1.4M");
    await shoot(page, "connect-openai-tested");

    const state: FixtureState = await fixture(page);
    expect(state.tests[0]!.body).toEqual({
      provider: "openai",
      config: {},
      secrets: { adminKey: "sk-admin-e2e-test-key-0000000000000001" },
    });

    await submit(page).click();
    await expect(dialog(page)).toBeHidden();

    const saved: FixtureState = await fixture(page);
    expect(saved.creates).toHaveLength(1);
    expect(saved.creates[0]).toMatchObject({
      name: "OpenAI",
      provider: "openai",
      config: {},
      isEnabled: true,
    });
    expect(JSON.parse(saved.creates[0]!["secrets"] as string)).toEqual({
      adminKey: "sk-admin-e2e-test-key-0000000000000001",
    });
  });

  test("a refused key says so, what to do, and what the provider answered", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers&verdict=auth");

    await page.getByTestId("llm-connection-tile-openai").click();
    await dialog(page).getByPlaceholder("sk-admin-...").fill("sk-admin-wrong");
    await next(page).click();
    await dialog(page).getByTestId("llm-connection-test-button").click();

    const failed: Locator = dialog(page).getByTestId(
      "llm-connection-test-fail",
    );
    await expect(failed).toContainText("The key or secret was not accepted.");
    await expect(failed).toContainText("Check that you copied all of it");
    await expect(
      dialog(page).getByTestId("llm-connection-test-details"),
    ).toContainText("HTTP 401");
    await shoot(page, "connect-openai-refused");
  });

  test("Next waits for every required setting", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers");

    await page.getByTestId("llm-connection-tile-azure-openai").click();
    await next(page).click();

    // Still on Credentials, saying what is missing; the test is a step away.
    await expect(dialog(page)).toContainText("Directory (tenant) ID");
    await expect(
      dialog(page).getByTestId("llm-connection-test-panel"),
    ).toHaveCount(0);
    await expect(
      dialog(page)
        .getByText(/required/i)
        .first(),
    ).toBeVisible();
  });

  test("Azure: the cloud is folded under More fields and saved as its default", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers");

    await page.getByTestId("llm-connection-tile-azure-openai").click();

    await dialog(page)
      .getByPlaceholder("00000000-0000-0000-0000-000000000000")
      .nth(0)
      .fill("b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c");
    await dialog(page)
      .getByPlaceholder("00000000-0000-0000-0000-000000000000")
      .nth(1)
      .fill("00001111-aaaa-2222-bbbb-3333cccc4444");
    await dialog(page)
      .getByPlaceholder("00000000-0000-0000-0000-000000000000")
      .nth(2)
      .fill("d0cfe6b2-9ac0-4464-9919-dccaee2e48c0");
    await dialog(page).locator('input[type="password"]').fill("client~secret");
    await expect(dialog(page)).toContainText("More fields");
    await shoot(page, "connect-azure-credentials");

    await next(page).click();
    await submit(page).click();
    await expect(dialog(page)).toBeHidden();

    const saved: FixtureState = await fixture(page);
    expect(saved.creates[0]).toMatchObject({
      provider: "azure-openai",
      config: {
        tenantId: "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c",
        clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
        subscriptionId: "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0",
        cloud: "public",
      },
    });
  });
});

/*
 * #5547: Cursor's usage and cost by person, read with a team Admin API key -
 * beside its OpenTelemetry Export, which the form names so nobody picks one
 * not knowing of the other. Cursor is looked for with the company AI tools
 * as well, and connects from there.
 */
test.describe("connecting Cursor", () => {
  test("the Admin API key, the other way in, a test that counts the team, and what is saved", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers&verdict=cursor");

    await panel(page, "providers")
      .getByTestId("llm-connection-tile-cursor")
      .click();
    await expect(dialog(page)).toBeVisible();
    await expect(dialog(page)).toContainText("Connect Cursor");
    // Usage and cost, not conversations: said under the title.
    await expect(dialog(page).getByTestId("modal-description")).toHaveText(
      "Tokens, requests and cost by hour, person and model, and how many of your members use Cursor. Not what they asked it.",
    );

    const hint: Locator = dialog(page).getByTestId(
      "llm-connection-credentials-hint",
    );
    await expect(hint).toContainText("Settings, Cursor Admin API Keys");
    await expect(hint).toContainText("Teams and Enterprise plans");
    await expect(
      dialog(page).getByTestId("llm-connection-guide-link"),
    ).toHaveAttribute(
      "href",
      /\/docs\/telemetry\/ai-provider-accounts#cursor$/,
    );

    /*
     * The other way in, beside the key: Cursor's own OpenTelemetry Export,
     * as a footnote with its guide - an addition, not a step before the key.
     */
    const otherWay: Locator = dialog(page).getByTestId(
      "llm-connection-other-way",
    );
    await expect(otherWay).toHaveText(
      "Cursor Enterprise can also send the team's usage as it happens, with its OpenTelemetry Export. Read how",
    );
    await expect(
      otherWay.getByTestId("llm-connection-other-way-link"),
    ).toHaveAttribute("href", /\/docs\/telemetry\/cursor$/);
    await expect(
      dialog(page)
        .getByTestId("llm-connection-footnotes")
        .getByTestId("llm-connection-reads-only"),
    ).toHaveText("OneUptime only reads usage and cost.");

    const key: Locator = dialog(page).getByPlaceholder("crsr_...");
    await expect(key).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-cursor-credentials");

    await key.fill(CURSOR_KEY);
    await next(page).click();
    await dialog(page).getByTestId("llm-connection-test-button").click();

    const passed: Locator = dialog(page).getByTestId(
      "llm-connection-test-pass",
    );
    await expect(passed).toContainText(
      "It works. Here is what the account used in the last 7 days.",
    );
    await expect(passed).toContainText("$96.25");
    // The team's members, beside the people who used it.
    const figures: Locator = passed.getByTestId("llm-connection-test-figures");
    await expect(figures).toContainText("Members");
    await expect(figures).toContainText("40");
    await expect(figures).toContainText("People");
    await shoot(page, "connect-cursor-tested");

    const state: FixtureState = await fixture(page);
    expect(state.tests[0]!.body).toEqual({
      provider: "cursor",
      config: {},
      secrets: { apiKey: CURSOR_KEY },
    });

    await submit(page).click();
    await expect(dialog(page)).toBeHidden();

    const saved: FixtureState = await fixture(page);
    expect(saved.creates).toHaveLength(1);
    expect(saved.creates[0]).toMatchObject({
      name: "Cursor",
      provider: "cursor",
      config: {},
      isEnabled: true,
    });
    expect(JSON.parse(saved.creates[0]!["secrets"] as string)).toEqual({
      apiKey: CURSOR_KEY,
    });
  });

  test("a key that may not read the team says what Cursor needs", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers&verdict=cursor-permission");

    await panel(page, "providers")
      .getByTestId("llm-connection-tile-cursor")
      .click();
    await dialog(page).getByPlaceholder("crsr_...").fill(CURSOR_KEY);
    await next(page).click();
    await dialog(page).getByTestId("llm-connection-test-button").click();

    const failed: Locator = dialog(page).getByTestId(
      "llm-connection-test-fail",
    );
    // Cursor's words, not a role or scope Cursor does not have.
    await expect(failed).toContainText(
      "Cursor accepted the key, but it may not read the team's usage.",
    );
    await expect(failed).toContainText(
      "Use an Admin API key of a Teams or Enterprise team",
    );
    await expect(failed).not.toContainText("the role or scope");
    await expect(
      dialog(page).getByTestId("llm-connection-test-details"),
    ).toContainText("HTTP 403");
    await shoot(page, "connect-cursor-refused");
  });

  test("looked for with the company AI tools, it connects from there", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=tools&verdict=cursor");

    await panel(page, "tools")
      .getByTestId("llm-other-ai-tools-summary")
      .click();

    const entry: Locator = panel(page, "tools").getByTestId(
      "llm-other-ai-tool-cursor",
    );
    await expect(entry).toContainText("not conversations");
    await entry.getByTestId("llm-other-ai-tool-connect-cursor").click();

    // The provider account's form, not a company tool's.
    await expect(dialog(page)).toContainText("Connect Cursor");
    await expect(dialog(page).getByPlaceholder("crsr_...")).toBeVisible();
    await expect(
      dialog(page).getByTestId("llm-connection-readers"),
    ).toHaveCount(0);
    await shoot(page, "connect-cursor-from-tools");
  });

  test("a Cursor team's row: what it cost, its members, and a read still catching up", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=cursor&way=providers");

    const providers: Locator = panel(page, "providers");

    await expect(
      providers.getByText("$96.25 over the last 7 days"),
    ).toBeVisible();
    // A big team: both numbers written alike, never "1031 of 1,248".
    await expect(
      providers.getByTestId("llm-connection-people-summary"),
    ).toHaveText("1,031 of 1,248 members active in the last 7 days");
    await expect(
      providers.getByTestId("llm-connection-reading-note"),
    ).toHaveText("Still reading earlier usage");
    /*
     * The list says over its rows when this server reads each account: a
     * Cursor team's by the hour, as Node did, every other one every 15
     * minutes (#15613 reads every provider of the catalog).
     */
    await expect(providers).toContainText(
      "Read every 15 minutes, Cursor every hour.",
    );
    await expect(
      page.getByTestId("llm-connection-tile-connected-cursor"),
    ).toBeVisible();

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-cursor-row");

    // In German, the German way: "1.031 von 1.248", never "1031 von 1.248".
    await open(page, "state=cursor&way=providers&lang=de");

    const german: Locator = panel(page, "providers").getByTestId(
      "llm-connection-people-summary",
    );

    await expect(german).toHaveText(
      "1.031 von 1.248 Mitgliedern in den letzten 7 Tagen aktiv",
    );
    // Whole - wrapped if need be - never cut off at the column's edge.
    expect(
      await german.evaluate((element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      }),
    ).toBeLessThanOrEqual(1);
    await shoot(page, "connect-cursor-row-german");
  });

  test("a busy team's test counts its requests, and says when cost and tokens arrive", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=providers&verdict=cursor-busy");

    await panel(page, "providers")
      .getByTestId("llm-connection-tile-cursor")
      .click();
    await dialog(page).getByPlaceholder("crsr_...").fill(CURSOR_KEY);
    await next(page).click();
    await dialog(page).getByTestId("llm-connection-test-button").click();

    const passed: Locator = dialog(page).getByTestId(
      "llm-connection-test-pass",
    );
    const figures: Locator = passed.getByTestId("llm-connection-test-figures");

    await expect(figures).toContainText("48.2K");
    await expect(figures).toContainText("1,248");
    await expect(figures).not.toContainText("Cost");
    // No cost shown, and why: not a team that spent nothing.
    await expect(passed).toContainText(
      "A busy team's test counts its requests only. Cost, tokens and people arrive with the first read.",
    );
    await shoot(page, "connect-cursor-busy");
  });

  test("the setup check says when Cursor's OpenTelemetry Export arrives too, and that the two are never added together", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=cursor&otel=cursor");

    const cursor: Locator = page
      .getByTestId("llm-setup-check-accounts")
      .getByTestId(`llm-setup-check-connection-${CURSOR_CONNECTION}`);

    await expect(cursor).toContainText("Cursor");
    await expect(cursor).toContainText("Last used");
    await expect(cursor).toContainText(
      "Cursor's OpenTelemetry Export arrives too.",
    );
    await expect(cursor).toContainText("never added together");
    await shoot(page, "connect-setup-check-cursor");

    // With the Admin API key alone, nothing to keep apart.
    await open(page, "state=cursor");
    await expect(
      page
        .getByTestId("llm-setup-check-accounts")
        .getByTestId(`llm-setup-check-connection-${CURSOR_CONNECTION}`),
    ).toContainText("Last used");
    await expect(
      page.getByTestId("llm-setup-check-accounts"),
    ).not.toContainText("OpenTelemetry Export");
  });
});

test.describe("connecting a company AI tool", () => {
  test("Claude Enterprise: who can read, whether text is kept, and telling people", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "way=tools&verdict=tool");

    await page.getByTestId("llm-connection-tile-claude-enterprise").click();
    await expect(
      dialog(page).getByTestId("llm-connection-credentials-hint"),
    ).toContainText("Compliance API");
    // A company tool's key is not about usage and cost.
    await expect(
      dialog(page).getByTestId("llm-connection-reads-only"),
    ).toHaveCount(0);
    await dialog(page)
      .getByPlaceholder("sk-ant-api01-...")
      .fill("sk-ant-api01-e2e-compliance-key");
    await next(page).click();

    // Privacy: owners and admins only, and text kept, until changed.
    const readers: Locator = dialog(page).getByTestId("llm-connection-readers");
    await expect(dialog(page)).toContainText("Who can read conversations");
    await expect(
      readers.getByRole("radio", { name: "Project Owners and Project Admins" }),
    ).toBeChecked();
    await expect(
      readers.getByRole("radio", { name: "Everyone who can read AI calls" }),
    ).not.toBeChecked();
    await expect(dialog(page)).toContainText("Keep what was written");
    await expect(
      dialog(page).getByTestId("llm-tell-your-people"),
    ).toBeVisible();
    await shoot(page, "connect-claude-privacy");

    await next(page).click();
    await dialog(page).getByTestId("llm-connection-test-button").click();
    const passed: Locator = dialog(page).getByTestId(
      "llm-connection-test-pass",
    );
    await expect(passed).toContainText(
      "It works. Here is what the first read will bring in.",
    );
    await expect(passed).toContainText("48");

    await submit(page).click();
    await expect(dialog(page)).toBeHidden();

    const saved: FixtureState = await fixture(page);
    expect(saved.creates[0]).toMatchObject({
      provider: "claude-enterprise",
      conversationReaders: "admins",
      storeConversationText: true,
    });
  });
});

test.describe("the list of connections", () => {
  test("says how each connection is doing and what its last read found", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected&way=providers");

    // The list's own row: the setup check above names the account too.
    await expect(
      panel(page, "providers").getByText("OpenAI production"),
    ).toBeVisible();
    await expect(page.getByText("Working").first()).toBeVisible();
    await expect(
      panel(page, "providers").getByText("Not working").first(),
    ).toBeVisible();
    await expect(page.getByText("$182.40 over the last 3 days")).toBeVisible();
    await expect(
      page.getByTestId("llm-connection-tile-connected-openai"),
    ).toBeVisible();

    await shoot(page, "connect-connected");

    await way(page, "tools").click();
    await expect(
      page.getByText("Waiting for the first read").first(),
    ).toBeVisible();
  });

  test("the error of a failing connection opens in full, with what to do", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected&way=providers");

    await page.getByRole("button", { name: "View error" }).first().click();
    await expect(page.getByTestId("llm-connection-error")).toContainText(
      "AuthorizationFailed",
    );
    /*
     * A permission failure, in the words a test uses for it: an Azure
     * connection's are Azure's own, which say what the app registration
     * may not read (#12581).
     */
    await expect(page.getByTestId("llm-connection-error-words")).toContainText(
      "Azure accepted the app registration, but it may not read the subscription's Azure OpenAI or Foundry resources.",
    );
    await shoot(page, "connect-last-error");
  });

  test("Read now queues a read and says how to see it end", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected&way=providers");

    await page.getByRole("button", { name: "Read now" }).first().click();
    await expect(page.getByTestId("llm-connections-notice")).toContainText(
      "Refresh the list in a minute",
    );

    const state: FixtureState = await fixture(page);
    expect(state.readNows).toHaveLength(1);
    expect(state.readNows[0]).toMatch(
      /^(\/api)?\/llm-observability-connection\/20000000-0000-4000-8000-000000000001\/read-now$/,
    );
  });

  test("editing keeps the stored key unless a new one is typed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected&way=providers");

    // The row's other actions are under its More actions menu.
    await page
      .getByRole("button", {
        name: "More actions for AI Connection: OpenAI production",
      })
      .click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    await expect(dialog(page)).toBeVisible();
    await expect(
      dialog(page).locator('input[type="password"]'),
    ).toHaveAttribute("placeholder", "Unchanged");
    // An edit asks for what changes, not where a key comes from.
    await expect(
      dialog(page).getByTestId("llm-connection-credentials-hint"),
    ).toHaveCount(0);

    // Credentials, then Test: Save is on the last step only.
    await next(page).click();
    await expect(
      dialog(page).getByTestId("llm-connection-test-panel"),
    ).toBeVisible();
    await submit(page).click();
    await expect(dialog(page)).toBeHidden();

    const state: FixtureState = await fixture(page);
    expect(state.updates).toHaveLength(1);
    expect(state.updates[0]!.data["secrets"]).toBeUndefined();
  });
});

test.describe("a connection that is off", () => {
  test("is turned on before anything else, and is not read now", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=off&way=providers");

    await expect(
      panel(page, "providers").getByText("Bedrock us-east-1"),
    ).toBeVisible();
    await expect(
      panel(page, "providers").getByText("Off", { exact: true }),
    ).toBeVisible();
    // The row's own button is Turn on; Read now is not offered.
    await expect(page.getByRole("button", { name: "Turn on" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Read now" })).toHaveCount(0);
    // An account that is off is still connected - it is just not read.
    await expect(
      page.getByTestId("llm-connect-way-providers-connected"),
    ).toHaveText("Connected");
    await expect(
      page.getByTestId("llm-connect-way-providers-failing"),
    ).toHaveCount(0);

    await page.getByRole("button", { name: "Turn on" }).click();

    const state: FixtureState = await fixture(page);
    expect(state.updates).toEqual([
      {
        id: "20000000-0000-4000-8000-000000000005",
        data: { isEnabled: true },
      },
    ]);
  });
});

/*
 * #5776: provider accounts connected and working, and empty conversations,
 * with nothing on the page to say why. The Setup check at the top of
 * Connect says what each way is bringing in right now.
 */
test.describe("the setup check", () => {
  /*
   * A new project: one line, not three groups of "none connected" over the
   * three ways that say the same right under it - which stay in view.
   */
  test("nothing set up: one line, and the three ways right under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    const check: Locator = page.getByTestId("llm-setup-check");

    await expect(check.getByText("Setup check", { exact: true })).toBeVisible();
    await expect(page.getByTestId("llm-setup-check-quiet")).toHaveText(
      "Nothing is coming in yet. Pick a way below to bring AI in.",
    );

    for (const group of ["apps", "accounts", "tools"]) {
      await expect(page.getByTestId(`llm-setup-check-${group}`)).toHaveCount(0);
    }

    for (const key of ["apps", "providers", "tools"]) {
      await expect(way(page, key)).toBeInViewport();
    }

    // The check reads the project, not a view's window.
    const state: FixtureState = await fixture(page);
    expect(state.setupChecks).toEqual([{}]);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-setup-check-empty");
  });

  test("provider accounts connected and no app sending: each account's line, and the way to send calls", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected");

    const accounts: Locator = page.getByTestId("llm-setup-check-accounts");

    await expect(
      page.getByTestId("llm-setup-check-line-apps-none"),
    ).toBeVisible();
    await expect(page.getByTestId("llm-setup-check-apps-action")).toHaveText(
      "Send your app's AI calls",
    );

    const openai: Locator = accounts.getByTestId(
      "llm-setup-check-connection-20000000-0000-4000-8000-000000000001",
    );
    await expect(openai).toContainText("OpenAI production");
    await expect(openai).toContainText("Last used");
    // An account that works and has usage is one line.
    await expect(openai).not.toContainText(
      "Azure OpenAI and ChatGPT use are not in it.",
    );

    const foundry: Locator = accounts.getByTestId(
      "llm-setup-check-connection-20000000-0000-4000-8000-000000000002",
    );
    /*
     * What failed in the product's words, and what to do - not Azure's
     * JSON. An Azure permission failure names the role to give, and where
     * (#12581).
     */
    await expect(foundry).toContainText(
      "Azure accepted the app registration, but it may not read the subscription's Azure OpenAI or Foundry resources.",
    );
    await expect(foundry).toContainText(
      "Give the app registration the Monitoring Reader role on the subscription, or on the resource groups, that hold them. Then test again.",
    );
    await expect(foundry).not.toContainText("AuthorizationFailed");
    await expect(
      foundry.getByTestId(
        "llm-setup-check-line-connection-20000000-0000-4000-8000-000000000002",
      ),
    ).toHaveAttribute("data-tone", "error");

    await expect(
      page.getByTestId(
        "llm-setup-check-line-connection-20000000-0000-4000-8000-000000000003",
      ),
    ).toHaveAttribute("data-tone", "waiting");
    await expect(page.getByTestId("llm-setup-check-tools")).toContainText(
      "Waiting for the first read",
    );

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-setup-check-connected");
  });

  /*
   * A connection is a row: its name and how it stands side by side where
   * the card is wide, so a busy project's accounts read as a list; the
   * status under the name on a phone. The next step sits under what it
   * answers, in line with the text.
   */
  test("a connection's name and status share a row on a desktop, and stack on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=connected");

    const row: Locator = page.getByTestId(
      "llm-setup-check-connection-20000000-0000-4000-8000-000000000001",
    );
    const boxes: Array<FrameBox> = await boxesInOneFrame([
      row.getByTestId("llm-setup-check-connection-name"),
      row.getByTestId(
        "llm-setup-check-line-connection-20000000-0000-4000-8000-000000000001",
      ),
    ]);
    const name: FrameBox = boxes[0]!;
    const status: FrameBox = boxes[1]!;

    if (test.info().project.name === "phone") {
      expect(status.y).toBeGreaterThanOrEqual(name.y + name.height - 1);
    } else {
      expect(Math.abs(status.y - name.y)).toBeLessThanOrEqual(4);
      expect(status.x).toBeGreaterThan(name.x + name.width);
    }

    const apps: Locator = page.getByTestId("llm-setup-check-apps");
    const [finding, action] = await boxesInOneFrame([
      apps.getByTestId("llm-setup-check-line-apps-none"),
      apps.getByTestId("llm-setup-check-apps-action"),
    ]);

    // Under the finding, at every width.
    expect(action!.y).toBeGreaterThanOrEqual(finding!.y + finding!.height - 1);
  });

  test("apps sending AI calls: how many, through which provider, and nothing to open", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "state=done");

    const apps: Locator = page.getByTestId("llm-setup-check-apps");

    await expect(apps).toContainText("AI calls in the past 7 days, from");
    await expect(apps).toContainText("Through OpenAI.");
    await expect(apps).toContainText(
      "Prompts and answers recorded on 100% of answers.",
    );
    await expect(page.getByTestId("llm-setup-check-apps-action")).toHaveCount(
      0,
    );

    await shoot(page, "connect-setup-check-done");
  });

  test("Check again reads it again", async ({ page }: { page: Page }) => {
    await open(page, "state=connected");

    await expect(
      page.getByTestId("llm-setup-check-line-apps-none"),
    ).toBeVisible();

    await page
      .getByTestId("llm-setup-check")
      .getByRole("button", { name: "Check again" })
      .click();

    await expect
      .poll(async () => {
        return (await fixture(page)).setupChecks.length;
      })
      .toBe(2);
  });
});

test.describe("who may connect", () => {
  test("a member sees the ways in, but cannot connect, test or read now, and is told why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "role=member&state=connected&way=providers");

    await expect(page.getByTestId("llm-connection-tile-openai")).toBeDisabled();
    await expect(
      panel(page, "providers").getByTestId("llm-connect-locked"),
    ).toContainText("Project Owner");
    await expect(
      page.getByRole("button", { name: "Read now" }).first(),
    ).toBeDisabled();

    // Nor Cursor from the company AI tools.
    await way(page, "tools").click();
    await panel(page, "tools")
      .getByTestId("llm-other-ai-tools-summary")
      .click();
    await expect(
      panel(page, "tools").getByTestId("llm-other-ai-tool-connect-cursor"),
    ).toBeDisabled();
  });
});

test.describe("the Connect page in the dark theme and in Japanese", () => {
  test("dark", async ({ page }: { page: Page }) => {
    await open(page, "theme=dark&state=connected&way=providers");

    const background: string = await way(page, "apps").evaluate(
      (element: Element) => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    expect(background).not.toBe("rgb(255, 255, 255)");

    // The picked way is marked in the dark too.
    const picked: string = await way(page, "providers").evaluate(
      (element: Element) => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    expect(picked).not.toBe(background);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await shoot(page, "connect-dark");
  });

  test("Japanese", async ({ page }: { page: Page }) => {
    await open(page, "lang=ja");

    for (const key of ["apps", "providers", "tools"]) {
      await expect(way(page, key)).toHaveText(JAPANESE_SCRIPT);
    }

    await shoot(page, "connect-japanese");

    /*
     * Cursor is a product's name, never the text cursor's word (カーソル):
     * on its tile, its form's title and its entry with the company tools.
     */
    await way(page, "providers").click();

    const tile: Locator = panel(page, "providers").getByTestId(
      "llm-connection-tile-cursor",
    );

    await expect(tile).toContainText("Cursor");
    await expect(tile).not.toContainText("カーソル");
    await tile.click();
    await expect(dialog(page)).toContainText("Cursor を接続");
    await dialog(page).getByTestId("modal-footer-close-button").click();
    await expect(dialog(page)).toBeHidden();

    await way(page, "tools").click();
    await panel(page, "tools")
      .getByTestId("llm-other-ai-tools-summary")
      .click();
    await expect(
      panel(page, "tools").getByTestId("llm-other-ai-tool-connect-cursor"),
    ).toHaveText("Cursor を接続");
    await expect(panel(page, "tools")).not.toContainText("カーソル");
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German, Persian and Japanese whole, parsed on every page load of every
 * test. English is in the bundle now, and each other language a chunk of its
 * own, loaded only by a page drawn in it (SuiteHelpers/FixtureLocales.js),
 * built as the Dashboard ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "fa", "ja"],
  address: (language: string): string => {
    return language === "en" ? "/" : `/?lang=${language}`;
  },
});
