import {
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
  FrameBox,
  joinPiecesByLine,
} from "../SuiteHelpers/Frames";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";
import { dropdownIn } from "../SuiteHelpers/Dropdowns";

/*
 * Renders the real public and private note pages of incidents, alerts,
 * scheduled maintenance events and both kinds of episode against the offline
 * fixture (Fixture/Fixture.js). The layouts, side menus, pages and the notes
 * feed are production components; only the data boundary is synthetic.
 *
 * Every test runs with the browser clock pinned and a network fence that
 * aborts anything leaving the fixture server, and fails on uncaught page
 * errors or on any request the fixture does not model.
 */

// The fixture server's port (playwright.event-notes-ui.config.ts).
const PORT: string = process.env["EVENT_NOTES_FIXTURE_PORT"] || "4229";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-14T18:20:00.000Z");

function uuid(prefix: string, suffix: number): string {
  return `${prefix}-0000-4000-8000-${String(suffix).padStart(12, "0")}`;
}

/*
 * The Retry and Resend confirmations of a public note's notification
 * (SubscriberNotificationResendCopy in the Dashboard).
 */
const RETRY_CONFIRM_TITLE: string = "Retry this notification?";
const RESEND_CONFIRM_TITLE: string = "Send this notification again?";
const NOTE_RETRY_DESCRIPTION: string =
  "Retry sends this note only to the subscribers who were not sent it yet. If the status pages this incident is limited to have changed since the note was posted, it goes to the pages it is limited to now.";
const NOTE_RESEND_DESCRIPTION: string =
  "This note is sent again to the subscribers of every status page this incident reaches now, including the pages that were sent it before. If the status pages this incident is limited to have changed since the note was posted, it goes to the pages it is limited to now.";

const DASHBOARD: string = `/dashboard/${PROJECT_ID}`;
const INCIDENT: string = `${DASHBOARD}/incidents/${uuid("20000000", 1042)}`;
const ALERT: string = `${DASHBOARD}/alerts/${uuid("30000000", 311)}`;
const MAINTENANCE: string = `${DASHBOARD}/scheduled-maintenance-events/${uuid("40000000", 58)}`;
const INCIDENT_EPISODE: string = `${DASHBOARD}/incidents/episodes/${uuid("50000000", 12)}`;
const ALERT_EPISODE: string = `${DASHBOARD}/alerts/episodes/${uuid("60000000", 7)}`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/event-notes-ui",
);

interface NotesPage {
  name: string;
  path: string;
  visibility: "public" | "private";
  /*
   * Who reads a note, beside Public or Private: a private note names its
   * event, the people who can see it (#7595).
   */
  audienceHint: string;
  pageTitle: string;
  firstNote: string;
  hasSwitch: boolean;
  hasAI: boolean;
  hasAttachments: boolean;
}

const PAGES: Array<NotesPage> = [
  {
    name: "incident-public-notes",
    path: `${INCIDENT}/public-notes`,
    visibility: "public",
    audienceHint: "Visible on your status page",
    pageTitle: "INC-1042 Checkout API returning 502s for EU customers",
    firstNote: "A fix has been rolled out to every EU region",
    hasSwitch: true,
    hasAI: true,
    hasAttachments: true,
  },
  {
    name: "incident-private-notes",
    path: `${INCIDENT}/internal-notes`,
    visibility: "private",
    audienceHint: "Only people who can see this incident can read this",
    pageTitle: "INC-1042 Checkout API returning 502s for EU customers",
    firstNote: "Watching the 5xx panel before closing out.",
    hasSwitch: true,
    hasAI: true,
    hasAttachments: true,
  },
  {
    name: "alert-private-notes",
    path: `${ALERT}/internal-notes`,
    visibility: "private",
    audienceHint: "Only people who can see this alert can read this",
    pageTitle: "ALT-311 p99 latency above 2s on payments-worker",
    firstNote: "Scaling the consumer group from 6 to 12 pods.",
    hasSwitch: false,
    hasAI: true,
    hasAttachments: true,
  },
  {
    name: "scheduled-maintenance-public-notes",
    path: `${MAINTENANCE}/public-notes`,
    visibility: "public",
    audienceHint: "Visible on your status page",
    pageTitle: "#58 Primary database failover drill",
    firstNote: "The failover drill starts at 22:00 UTC.",
    hasSwitch: true,
    hasAI: true,
    hasAttachments: true,
  },
  {
    name: "scheduled-maintenance-private-notes",
    path: `${MAINTENANCE}/internal-notes`,
    visibility: "private",
    audienceHint:
      "Only people who can see this maintenance event can read this",
    pageTitle: "#58 Primary database failover drill",
    firstNote: "Runbook reviewed.",
    hasSwitch: true,
    hasAI: true,
    hasAttachments: true,
  },
  {
    name: "incident-episode-public-notes",
    path: `${INCIDENT_EPISODE}/public-notes`,
    visibility: "public",
    audienceHint: "Visible on your status page",
    pageTitle: "#12 EU edge network degradation",
    firstNote: "Several services in Europe are degraded.",
    hasSwitch: true,
    hasAI: false,
    hasAttachments: true,
  },
  {
    name: "incident-episode-private-notes",
    path: `${INCIDENT_EPISODE}/internal-notes`,
    visibility: "private",
    audienceHint: "Only people who can see this episode can read this",
    pageTitle: "#12 EU edge network degradation",
    firstNote: "Grouped INC-1042, INC-1043 and INC-1045",
    hasSwitch: true,
    hasAI: false,
    hasAttachments: false,
  },
  {
    name: "alert-episode-private-notes",
    path: `${ALERT_EPISODE}/internal-notes`,
    visibility: "private",
    audienceHint: "Only people who can see this episode can read this",
    pageTitle: "#7 Payments worker saturation",
    firstNote: "All 5 alerts in this episode",
    hasSwitch: false,
    hasAI: false,
    hasAttachments: false,
  },
];

interface RecordedWrite {
  modelName: string;
  id?: string;
  formType?: number;
  data?: Record<string, unknown>;
  miscDataProps?: Record<string, unknown>;
}

interface RecordedModelRequest {
  modelName: string;
  query?: Record<string, unknown>;
  select?: Record<string, unknown>;
  sort?: Record<string, unknown>;
  skip?: number;
  limit?: number;
}

interface FixtureState {
  listRequests: Array<RecordedModelRequest>;
  getItemRequests: Array<RecordedModelRequest>;
  apiRequests: Array<{ method: string; url: string; body: unknown }>;
  creates: Array<RecordedWrite>;
  updates: Array<RecordedWrite>;
  deletes: Array<RecordedWrite>;
  unhandled: Array<unknown>;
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

  // Every fixture date is relative to the moment the page loads.
  await page.clock.setFixedTime(NOW);
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);

  const hasFixture: boolean = await page
    .evaluate((): boolean => {
      return Boolean(
        (window as unknown as { __eventNotesFixture?: unknown })
          .__eventNotesFixture,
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
  notesPage: NotesPage,
  query: string = "",
): Promise<void> {
  await page.goto(`${notesPage.path}${query ? `?${query}` : ""}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
  await expect(page.getByTestId("event-notes")).toBeVisible({
    timeout: 30000,
  });
  await expect(page.getByTestId("notes-loading")).toHaveCount(0, {
    timeout: 30000,
  });
}

async function fixture(page: Page): Promise<FixtureState> {
  return page.evaluate((): FixtureState => {
    return JSON.parse(
      JSON.stringify(
        (window as unknown as { __eventNotesFixture: FixtureState })
          .__eventNotesFixture,
      ),
    ) as FixtureState;
  });
}

function notesPage(name: string): NotesPage {
  return PAGES.find((candidate: NotesPage) => {
    return candidate.name === name;
  })!;
}

const INCIDENT_PUBLIC: NotesPage = notesPage("incident-public-notes");
const INCIDENT_PRIVATE: NotesPage = notesPage("incident-private-notes");
const ALERT_PRIVATE: NotesPage = notesPage("alert-private-notes");

function cards(page: Page): Locator {
  return page.getByTestId("note-card");
}

function card(page: Page, text: string): Locator {
  return cards(page).filter({ hasText: text });
}

async function openComposer(page: Page): Promise<Locator> {
  await page
    .getByTestId("note-composer-prompt")
    .getByRole("button")
    .first()
    .click();
  const composer: Locator = page.getByTestId("note-composer");
  await expect(composer).toBeVisible();
  await expect(
    composer.locator('[contenteditable="true"]').first(),
  ).toBeFocused();
  return composer;
}

/*
 * 'Preview' beside the public note composer's notify box: one word on
 * screen, named for what it previews (SubscriberNotificationPreviewCopy).
 */
const PREVIEW_NAME: string = "Preview notification";
const PREVIEW_NOTIFY_LABEL: string = "Notify status page subscribers";
const PREVIEW_WAITING_REASON: string =
  "Write the note first to preview the email it sends.";

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

function previewLink(composer: Locator): Locator {
  return composer.getByRole("button", { name: PREVIEW_NAME });
}

async function boxOf(locator: Locator): Promise<Box> {
  const box: Box | null = await locator.boundingBox();
  expect(box, "the element should be laid out").not.toBeNull();
  return box!;
}

async function colorOf(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    return window.getComputedStyle(element).color;
  });
}

// Its colour and how strongly it is drawn: a locked control is faded (#5482).
async function lookOf(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    const computed: CSSStyleDeclaration = window.getComputedStyle(element);
    return `${computed.color} ${computed.opacity}`;
  });
}

interface PreviewStyle {
  borderTopWidth: string;
  backgroundColor: string;
  boxShadow: string;
  fontSize: string;
  textDecorationLine: string;
}

async function previewStyle(locator: Locator): Promise<PreviewStyle> {
  return locator.evaluate((element: Element): PreviewStyle => {
    const computed: CSSStyleDeclaration = window.getComputedStyle(element);
    return {
      borderTopWidth: computed.borderTopWidth,
      backgroundColor: computed.backgroundColor,
      boxShadow: computed.boxShadow,
      fontSize: computed.fontSize,
      textDecorationLine: computed.textDecorationLine,
    };
  });
}

// What the page asked the notification preview API.
async function previewRequests(
  page: Page,
): Promise<Array<{ method: string; url: string; body: unknown }>> {
  return (await fixture(page)).apiRequests.filter(
    (request: { url: string }): boolean => {
      return request.url.includes("/subscriber-notification-preview/");
    },
  );
}

async function openActions(noteCard: Locator): Promise<void> {
  await noteCard.getByRole("button", { name: "Note actions" }).click();
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
  });
}

/*
 * ---------------------------------------------------------------------------
 * Every note page
 * ---------------------------------------------------------------------------
 */

test.describe("every note page", () => {
  for (const notesPageCase of PAGES) {
    test(`${notesPageCase.name} shows its feed and composer`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, notesPageCase);

      await expect(page.getByRole("heading", { level: 1 })).toHaveText(
        notesPageCase.pageTitle,
      );

      const header: Locator = page.getByTestId("notes-header");
      await expect(
        header.getByRole("heading", {
          name:
            notesPageCase.visibility === "public"
              ? /Public notes/
              : /Private notes/,
        }),
      ).toBeVisible();

      await expect(cards(page).first()).toContainText(notesPageCase.firstNote);
      await expect(page.getByTestId("notes-visibility-switch")).toHaveCount(
        notesPageCase.hasSwitch ? 1 : 0,
      );
      await expect(page.getByTestId("note-ai-button")).toHaveCount(
        notesPageCase.hasAI ? 1 : 0,
      );

      const composer: Locator = await openComposer(page);
      await expect(composer.getByTestId("note-audience-hint")).toHaveText(
        notesPageCase.audienceHint,
      );
      await expect(composer.getByTestId("note-audience")).not.toContainText(
        "team",
      );
      await expect(composer.getByTestId("note-notify-checkbox")).toHaveCount(
        notesPageCase.visibility === "public" ? 1 : 0,
      );
      await expect(composer.getByTestId("note-attach-button")).toHaveCount(
        notesPageCase.hasAttachments ? 1 : 0,
      );

      // The feed asked for this event's notes only.
      const list: RecordedModelRequest | undefined = (
        await fixture(page)
      ).listRequests.find((request: RecordedModelRequest) => {
        return request.modelName.toLowerCase().includes("note");
      });
      expect(list).toBeDefined();
      expect(Object.keys(list!.query || {})).toHaveLength(2);
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Writing notes
 * ---------------------------------------------------------------------------
 */

test.describe("writing a note", () => {
  test("types, posts with the keyboard, and sends exactly what was typed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);

    await page.keyboard.type("We are rolling out a fix to the last region.");
    await expect(composer.getByTestId("note-submit")).toBeEnabled();
    await page.keyboard.press("ControlOrMeta+Enter");

    await expect(
      card(page, "We are rolling out a fix to the last region."),
    ).toHaveCount(1);

    const created: RecordedWrite = (await fixture(page)).creates[0]!;
    expect(created.modelName).toBe("IncidentPublicNote");
    expect(created.data!["note"]).toBe(
      "We are rolling out a fix to the last region.",
    );
    expect(
      created.data!["shouldStatusPageSubscribersBeNotifiedOnNoteCreated"],
    ).toBe(true);
    expect(created.data!["incidentId"]).toMatchObject({
      value: uuid("20000000", 1042),
    });
    expect(created.data!["postedAt"]).toBeDefined();

    // Ready for the next note straight away.
    await expect(composer.locator('[contenteditable="true"]')).toHaveText("");
    await expect(composer.getByTestId("note-submit")).toBeDisabled();
    await expect(page.getByTestId("notes-count")).toHaveText("5");
  });

  test("a new public note's notification settles without a refresh", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    await openComposer(page);
    await page.keyboard.type("Watch this badge.");
    await page.getByTestId("note-submit").click();

    const badge: Locator = card(page, "Watch this badge.").getByTestId(
      "note-notification-status",
    );
    await expect(badge).toHaveText("Notifying subscribers");
    await expect(badge).toHaveText("Subscribers notified", {
      timeout: 30000,
    });
  });

  test("an incident declared quietly starts unticked, explains why, and posts false", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "quiet=1");
    const composer: Locator = await openComposer(page);

    await expect(
      composer.getByTestId("note-notify-checkbox"),
    ).not.toBeChecked();
    await expect(composer.getByTestId("note-notify-description")).toHaveText(
      "Unticked by default because status page subscribers were not notified when this incident was declared.",
    );

    await page.keyboard.type("Quiet update.");
    await composer.getByTestId("note-submit").click();
    await expect(card(page, "Quiet update.")).toHaveCount(1);

    expect(
      (await fixture(page)).creates[0]!.data![
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated"
      ],
    ).toBe(false);
    await expect(
      card(page, "Quiet update.").getByTestId("note-notification-status"),
    ).toHaveText("Subscribers not notified");
  });

  test("a template is inserted into the note, after what was typed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Update for EU customers.");

    await composer.getByTestId("note-template-menu-button").click();
    const menu: Locator = page.getByTestId("note-template-menu");
    await menu.getByRole("button", { name: /^Identified/ }).click();
    await expect(menu).toHaveCount(0);

    await expect(composer.locator('[contenteditable="true"]')).toContainText(
      "Update for EU customers.",
    );
    await expect(composer.locator('[contenteditable="true"]')).toContainText(
      "We have found the cause and are working on a fix.",
    );

    await composer.getByTestId("note-submit").click();
    await expect(card(page, "We have found the cause")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe(
      "Update for EU customers.\n\n**Identified.** We have found the cause and are working on a fix.",
    );
  });

  test("with no templates the menu says where to make one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "templates=none");

    await page.getByTestId("note-template-menu-button").click();
    const empty: Locator = page.getByTestId("note-templates-empty");
    await expect(empty).toContainText("No note templates yet");
    await expect(
      empty.getByRole("link", { name: /Create a template/ }),
    ).toHaveAttribute("href", `${DASHBOARD}/incidents/settings/note-templates`);
  });

  test("an AI draft lands in the composer and is only posted when asked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);

    await page.getByTestId("note-ai-button").click();
    await page.getByRole("button", { name: "Generate with AI" }).click();

    const composer: Locator = page.getByTestId("note-composer");
    await expect(composer.locator('[contenteditable="true"]')).toContainText(
      "a fix is being deployed",
    );
    expect((await fixture(page)).creates).toHaveLength(0);

    const request: { url: string; body: unknown } | undefined = (
      await fixture(page)
    ).apiRequests.find((entry: { url: string }) => {
      return entry.url.includes("/incident/generate-note-from-ai/");
    });
    expect(request?.body).toMatchObject({ noteType: "public" });
  });

  test("backdating a public note sends the chosen time", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Backdated.");

    await composer.getByTestId("note-posted-at-button").click();
    await composer.getByTestId("note-posted-at-input").fill("2026-09-14T17:05");
    await expect(composer.getByTestId("note-posted-at-button")).toContainText(
      "Sep 14",
    );
    await composer.getByTestId("note-submit").click();
    await expect(card(page, "Backdated.")).toHaveCount(1);

    expect((await fixture(page)).creates[0]!.data!["postedAt"]).toMatchObject({
      value: "2026-09-14T17:05:00.000Z",
    });
  });

  test("a refused post keeps the draft and says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE, "fail=create");
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Do not lose me.");
    await composer.getByTestId("note-submit").click();

    await expect(composer.getByTestId("note-composer-error")).toContainText(
      "Notes cannot be posted while the incident is being merged.",
    );
    await expect(composer.locator('[contenteditable="true"]')).toHaveText(
      "Do not lose me.",
    );
  });

  test("closing keeps the draft, also over a reload; only Discard draft throws it away, after asking", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PRIVATE);
    let composer: Locator = await openComposer(page);
    await page.keyboard.type("Half a thought");
    await expect(composer.getByTestId("note-draft-saved")).toBeVisible();

    // Closed, the line shows what was started.
    await composer.getByRole("button", { name: "Close" }).click();
    await expect(page.getByTestId("note-composer")).toHaveCount(0);
    const line: Locator = page.getByTestId("note-composer-prompt");
    await expect(line.getByTestId("note-draft-pill")).toHaveText("Draft");
    await expect(line).toContainText("Half a thought");

    await page.reload();
    await expect(line).toContainText("Half a thought");
    composer = await openComposer(page);
    await expect(composer.locator('[contenteditable="true"]')).toHaveText(
      "Half a thought",
    );

    await composer.getByRole("button", { name: "Discard draft" }).click();
    const confirm: Locator = page.getByRole("dialog", {
      name: "Discard this draft?",
    });
    await confirm.getByRole("button", { name: "Keep writing" }).click();
    await expect(confirm).toHaveCount(0);
    await expect(composer.locator('[contenteditable="true"]')).toHaveText(
      "Half a thought",
    );

    await composer.getByRole("button", { name: "Discard draft" }).click();
    await confirm.getByRole("button", { name: "Discard draft" }).click();
    await expect(page.getByTestId("note-composer")).toHaveCount(0);
    await expect(line.getByTestId("note-draft-pill")).toHaveCount(0);
    await expect(line).not.toContainText("Half a thought");
    expect((await fixture(page)).creates).toHaveLength(0);
  });

  /*
   * Chromium's insertHTML folds a code block inserted after text on a line
   * into that line, as a monospace <span> the note saved as plain text: the
   * Code Block button after "Run:" posted "Run:code blocknpm ci", and a
   * fenced block pasted there "Run:npm install". jsdom has no execCommand,
   * so only a real browser shows it.
   */
  test("a code block started at the end of a line is posted as a code block", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Run:");

    await composer.getByTitle("Code Block").click();
    // The block's placeholder is selected, so the command replaces it.
    await page.keyboard.type("npm ci");
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "npm ci")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe(
      "Run:\n```\nnpm ci\n```",
    );
  });

  test("the composer's toolbar is one line in the feed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);

    expect(
      await toolbarLayout(composer.getByTestId("markdown-editor-toolbar")),
    ).toEqual({
      rows: 1,
      spillsPastTheLine: false,
      isOneButtonTall: true,
    });
  });

  test("a fenced block pasted at the end of a line is posted as a code block", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Run:");

    // The paste event a real paste of that text delivers to the editor.
    const pasted: boolean = await composer
      .locator('[contenteditable="true"]')
      .evaluate((editable: HTMLElement): boolean => {
        const data: DataTransfer = new DataTransfer();
        data.setData("text/plain", "```\nnpm install\n```");
        const event: ClipboardEvent = new ClipboardEvent("paste", {
          clipboardData: data,
          bubbles: true,
          cancelable: true,
        });
        editable.dispatchEvent(event);
        return event.defaultPrevented;
      });
    expect(pasted).toBe(true);
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "npm install")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe(
      "Run:\n```\nnpm install\n```",
    );
  });

  /*
   * Tab moves list items by hand, which the browser's undo stack never hears
   * of: Ctrl+Z after Tab undid the typing before it and left the indent.
   */
  test("Ctrl+Z takes back a Tab indent in a list", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    await composer.getByTitle("Bullet List").click();
    await page.keyboard.type("alpha");
    await page.keyboard.press("Enter");
    await page.keyboard.type("beta");

    await page.keyboard.press("Tab");
    await expect(composer.locator('[contenteditable="true"] li li')).toHaveText(
      "beta",
    );
    await page.keyboard.press("ControlOrMeta+z");
    await expect(
      composer.locator('[contenteditable="true"] li li'),
    ).toHaveCount(0);

    // The caret is back in the item: what is typed next goes on after it.
    await page.keyboard.type(" gamma");
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "beta gamma")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe(
      "- alpha\n- beta gamma",
    );
  });

  /*
   * A list pasted into a list item went in by hand and stayed inside the
   * item, as a code block pasted there does: pasted into the bullet Enter
   * starts, it was a list nested in an empty item, posted as
   * "- first\n- - restart api" -- the double bullets of issue #4114.
   */
  test("a list pasted into a new bullet is posted as items of the list", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    await composer.getByTitle("Bullet List").click();
    await page.keyboard.type("first");
    await page.keyboard.press("Enter");

    // The paste event a real paste of that text delivers to the editor.
    const pasted: boolean = await composer
      .locator('[contenteditable="true"]')
      .evaluate((editable: HTMLElement): boolean => {
        const data: DataTransfer = new DataTransfer();
        data.setData("text/plain", "- restart api\n- check logs");
        const event: ClipboardEvent = new ClipboardEvent("paste", {
          clipboardData: data,
          bubbles: true,
          cancelable: true,
        });
        editable.dispatchEvent(event);
        return event.defaultPrevented;
      });
    expect(pasted).toBe(true);
    await expect(
      composer.locator('[contenteditable="true"] li li'),
    ).toHaveCount(0);
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "check logs")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe(
      "- first\n- restart api\n- check logs",
    );
  });

  /*
   * The Code Block button puts its block in by hand, and the code typed into
   * it is the browser's own edit. Ctrl+Z undid that typing, and the next
   * Ctrl+Z went to the browser's next entry: the "Run:" typed before the
   * block was deleted and the block stayed. Now the block goes, then "Run:".
   */
  test("Ctrl+Z takes back a code block after the code typed into it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    const editable: Locator = composer.locator('[contenteditable="true"]');
    const codeBlock: Locator = composer.getByTitle("Code Block");
    await page.keyboard.type("Run:");
    await codeBlock.click();
    /*
     * Typed once the toolbar shows the caret in the block, as it is for
     * anyone typing (#13143). Chromium dispatches the click's
     * selectionchange after input already queued, so code typed at once
     * pressed the button in its first key's render. The Tailwind runtime of
     * the fixture's page (the product's pages link the stylesheet their
     * build compiled) then rewrote its <style> for the button's new classes,
     * and a node leaving the document ends Chromium's typing undo step:
     * Ctrl+Z took back "pm ci" and left the "n".
     */
    await expect(codeBlock).toHaveAttribute("aria-pressed", "true");
    await page.keyboard.type("npm ci");

    await page.keyboard.press("ControlOrMeta+z");
    await expect(editable.locator("pre")).toHaveText("code block");
    await page.keyboard.press("ControlOrMeta+z");
    await expect(editable.locator("pre")).toHaveCount(0);
    await expect(editable).toHaveText("Run:");

    // The caret is back after "Run:": what is typed next goes on after it.
    await page.keyboard.type(" now");
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "Run: now")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe("Run: now");
  });

  /*
   * The arrow keys leave the caret inside a bold word at its very end. The
   * line split there for the code block copied the <b> into the second half
   * with nothing in it, which nothing showed and the note posted as
   * "**** then check".
   */
  test("a code block started right after a bold word posts no stray asterisks", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Run ");
    await page.keyboard.press("ControlOrMeta+b");
    await page.keyboard.type("this");
    await page.keyboard.press("ControlOrMeta+b");
    await page.keyboard.type(" then check");
    for (let step: number = 0; step < " then check".length; step++) {
      await page.keyboard.press("ArrowLeft");
    }

    await composer.getByTitle("Code Block").click();
    await page.keyboard.type("npm ci");
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "then check")).toHaveCount(1);
    const note: string = String(
      (await fixture(page)).creates[0]!.data!["note"],
    );
    expect(note).not.toContain("****");
    expect(note).toMatch(
      /^Run \*\*this\*\*\n```\nnpm ci\n```\n\n\s?then check$/,
    );
  });
});

/*
 * The notification preview opens from the composer, portalled out of it. Its
 * keys used to be stopped at the body so the composer would not see them,
 * which also kept them from the dialog's own document-level handler: Escape
 * did nothing and Tab walked out of the dialog. Now the dialog closes on
 * Escape and keeps Tab inside, and the composer ignores keys from outside
 * itself, so the draft survives.
 */
test.describe("previewing the notification", () => {
  test("the preview closes on Escape, keeps Tab inside it, and leaves the draft", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Rolling back the edge config.");

    await composer
      .getByRole("button", { name: "Preview notification" })
      .click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Preview notification",
    });
    await expect(
      dialog.getByTestId("subscriber-notification-preview-body"),
    ).toBeVisible();
    await expect(
      dialog.getByTestId("subscriber-notification-preview-subject"),
    ).toHaveText("[Update Incident] Card payments failing in the EU");

    // Tab from the dialog's last control comes back round inside it.
    const footerClose: Locator = dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Close" });
    await footerClose.focus();
    await page.keyboard.press("Tab");
    expect(
      await dialog.evaluate((element: Element): boolean => {
        return element.contains(document.activeElement);
      }),
    ).toBe(true);
    await page.keyboard.press("Shift+Tab");
    expect(
      await dialog.evaluate((element: Element): boolean => {
        return element.contains(document.activeElement);
      }),
    ).toBe(true);

    // Escape closes the dialog, not the draft.
    await dropdownIn(
      dialog.getByTestId("subscriber-notification-preview-page-select"),
    ).focus();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(composer).toBeVisible();
    await expect(composer.locator('[contenteditable="true"]')).toContainText(
      "Rolling back the edge config.",
    );
    expect((await fixture(page)).creates).toEqual([]);
  });

  /*
   * "This preview notification button is quite big. Can we please improve
   * the UI?" It was a bordered button with a 20px envelope on a line of its
   * own. Now it is 'Preview' - one word and an eye in the link colour - on
   * the notify box's own line, the size of the text it sits beside.
   */
  test("the preview is a small link on the notify box's line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Rolling back the edge config.");

    const line: Locator = composer.getByTestId("note-notify-line");
    const label: Locator = line.getByText(PREVIEW_NOTIFY_LABEL, {
      exact: true,
    });
    const preview: Locator = previewLink(composer);

    await expect(preview).toBeVisible();
    await expect(preview).toHaveText("Preview");
    await expect(preview).toHaveAttribute("aria-haspopup", "dialog");
    await expect(preview).not.toHaveAttribute("aria-disabled", "true");
    await expect(line.getByRole("button", { name: PREVIEW_NAME })).toHaveCount(
      1,
    );

    // On the label's line, to the right of it.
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

    // A word wide, with a 24px hit area, and the line no taller than its text.
    expect(previewBox.height).toBeLessThanOrEqual(24);
    expect(previewBox.width).toBeLessThan(100);
    expect((await boxOf(line)).height).toBeLessThanOrEqual(labelBox.height + 1);

    // No box of its own: no border, no background, no shadow, a 14px word.
    expect(await previewStyle(preview)).toEqual({
      borderTopWidth: "0px",
      backgroundColor: "rgba(0, 0, 0, 0)",
      boxShadow: "none",
      fontSize: "14px",
      textDecorationLine: "none",
    });
    // The link colour (indigo-600), underlined while the pointer is on it.
    await expect
      .poll(() => {
        return colorOf(preview);
      })
      .toBe("rgb(79, 70, 229)");
    await preview.hover();
    await expect
      .poll(async (): Promise<string> => {
        return (await previewStyle(preview)).textDecorationLine;
      })
      .toBe("underline");

    // Who it reaches is said under the line, not on it.
    await expect(composer.getByTestId("note-notify-audience")).toBeVisible();
    expect(
      (await boxOf(composer.getByTestId("note-notify-audience"))).y,
    ).toBeGreaterThan(previewBox.y + previewBox.height);

    await screenshot(page, "incident-public-notes-preview-link");
  });

  test("with nothing written it is faded, says why, and opens nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    const preview: Locator = previewLink(composer);

    await expect(preview).toBeVisible();
    await expect(preview).toHaveAttribute("aria-disabled", "true");
    // Still a stop for the keyboard: aria-disabled, never disabled.
    await expect(preview).not.toHaveAttribute("disabled");
    await expect(preview).toHaveAccessibleName(PREVIEW_NAME);
    await expect(preview).toHaveAccessibleDescription(PREVIEW_WAITING_REASON);
    // Its link colour at half strength, as every locked control looks (#5482).
    await expect
      .poll(() => {
        return lookOf(preview);
      })
      .toBe("rgb(79, 70, 229) 0.5");

    // The reason shows on hover.
    await preview.hover();
    await expect(page.getByRole("tooltip")).toHaveText(PREVIEW_WAITING_REASON);

    // Pressed by mouse or keyboard, it opens nothing and asks nothing.
    await preview.click({ force: true });
    await preview.focus();
    await expect(preview).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog", { name: PREVIEW_NAME })).toHaveCount(
      0,
    );
    expect(await previewRequests(page)).toEqual([]);

    // Once there is something to preview, the same link opens it.
    await composer.locator('[contenteditable="true"]').first().click();
    await page.keyboard.type("Rolling back.");
    await expect(preview).not.toHaveAttribute("aria-disabled", "true");
    await expect
      .poll(() => {
        return colorOf(preview);
      })
      .toBe("rgb(79, 70, 229)");
    await preview.click();
    await expect(
      page
        .getByRole("dialog", { name: PREVIEW_NAME })
        .getByTestId("subscriber-notification-preview-body"),
    ).toBeVisible();
    expect(await previewRequests(page)).toHaveLength(1);
  });

  test("the keyboard opens it, and closing the dialog gives the focus back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Rolling back the edge config.");

    const preview: Locator = previewLink(composer);
    await preview.focus();
    await page.keyboard.press("Enter");

    const dialog: Locator = page.getByRole("dialog", { name: PREVIEW_NAME });
    await expect(
      dialog.getByTestId("subscriber-notification-preview-body"),
    ).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(preview).toBeFocused();

    // Space opens it too, and Close hands the focus back the same way.
    await page.keyboard.press(" ");
    await expect(
      dialog.getByTestId("subscriber-notification-preview-body"),
    ).toBeVisible();
    await dialog
      .getByTestId("modal-footer")
      .getByRole("button", { name: "Close" })
      .click();
    await expect(dialog).toHaveCount(0);
    await expect(preview).toBeFocused();
    expect((await fixture(page)).creates).toEqual([]);
  });

  test("in the dark theme it keeps the link colour, faded while it waits", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "theme=dark");
    expect(
      await page.evaluate((): boolean => {
        return document.documentElement.classList.contains("dark");
      }),
    ).toBe(true);

    const composer: Locator = await openComposer(page);
    const preview: Locator = previewLink(composer);

    /*
     * Theme.css's light indigo for text-indigo-600 on a dark surface, at half
     * strength while there is nothing to preview (#5482's locked look).
     */
    await expect
      .poll(() => {
        return lookOf(preview);
      })
      .toBe("rgb(165, 180, 252) 0.5");

    await page.keyboard.type("Rolling back.");
    await expect(preview).not.toHaveAttribute("aria-disabled", "true");
    await expect
      .poll(() => {
        return lookOf(preview);
      })
      .toBe("rgb(165, 180, 252) 1");
    await preview.hover();
    await expect
      .poll(async (): Promise<string> => {
        return (await previewStyle(preview)).textDecorationLine;
      })
      .toBe("underline");

    await screenshot(page, "incident-public-notes-preview-link-dark");
  });

  test("on a phone it stays a word wide, inside the composer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Rolling back the edge config.");

    const preview: Locator = previewLink(composer);
    await expect(preview).toBeVisible();

    const [previewBox, composerBox, label] = (await boxesInOneFrame([
      preview,
      composer,
      composer
        .getByTestId("note-notify-line")
        .getByText(PREVIEW_NOTIFY_LABEL, { exact: true }),
    ])) as [FrameBox, FrameBox, FrameBox];

    // Not stretched across the screen as the old button was.
    expect(previewBox.width).toBeLessThan(100);
    expect(previewBox.height).toBeLessThanOrEqual(24);
    // Inside the composer, on the label's line or wrapped under it.
    expect(previewBox.x).toBeGreaterThanOrEqual(composerBox.x);
    expect(previewBox.x + previewBox.width).toBeLessThanOrEqual(
      composerBox.x + composerBox.width,
    );
    expect(previewBox.y).toBeGreaterThanOrEqual(label.y - 2);

    await screenshot(page, "incident-public-notes-preview-link-phone");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Editing, deleting and notifications
 * ---------------------------------------------------------------------------
 */

test.describe("managing notes", () => {
  test("edits a public note in place and asks for an update notification", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const noteCard: Locator = card(page, "rotating it now");

    await openActions(noteCard);
    await page.getByRole("menuitem", { name: "Edit note" }).click();

    const composer: Locator = noteCard.getByTestId("note-edit-composer");
    await expect(composer).toBeVisible();
    await expect(composer.getByTestId("note-attachment-summary")).toContainText(
      "lb-eu-west-1-errors.png",
    );
    await composer.locator('[contenteditable="true"]').first().click();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" Rotation complete.");
    await composer.getByTestId("note-notify-checkbox").check();
    await composer.getByTestId("note-submit").click();

    await expect(noteCard.getByTestId("note-edit-composer")).toHaveCount(0);
    await expect(noteCard.getByTestId("note-body")).toContainText(
      "Rotation complete.",
    );
    await expect(
      noteCard.getByTestId("note-update-notification-status"),
    ).toBeVisible();

    const update: RecordedWrite = (await fixture(page)).updates.find(
      (entry: RecordedWrite) => {
        return entry.modelName === "IncidentPublicNote";
      },
    )!;
    expect(update.data!["_id"]).toBe(uuid("70000000", 2));
    expect(String(update.data!["note"])).toContain("Rotation complete.");
    expect(update.miscDataProps).toEqual({ notifySubscribersOfUpdate: true });
  });

  test("deletes a note after confirming", async ({ page }: { page: Page }) => {
    await open(page, INCIDENT_PRIVATE);
    const noteCard: Locator = card(page, "Paged the edge on-call.");

    await openActions(noteCard);
    await page.getByRole("menuitem", { name: "Delete note" }).click();
    await expect(page.getByText("Delete this private note?")).toBeVisible();
    await page.getByRole("button", { name: "Delete note" }).click();

    await expect(card(page, "Paged the edge on-call.")).toHaveCount(0);
    expect((await fixture(page)).deletes).toEqual([
      {
        modelName: "IncidentInternalNote",
        id: uuid("70000000", 7),
      },
    ]);
  });

  test("a failed notification explains itself and can be retried", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const badge: Locator = card(page, "rotating it now").getByTestId(
      "note-notification-status",
    );
    await expect(badge).toHaveText("Notification failed");

    await badge.click();
    await expect(
      page.getByText("1,284 subscribers were not notified."),
    ).toBeVisible();
    await page.getByRole("button", { name: "Retry notification" }).click();

    // It asks first: what Retry does, and who it reaches now.
    const confirm: Locator = page.getByRole("dialog", {
      name: RETRY_CONFIRM_TITLE,
    });
    await expect(confirm).toBeVisible();
    await expect(
      confirm.getByTestId("note-notification-resend-description"),
    ).toHaveText(NOTE_RETRY_DESCRIPTION);
    await expect(
      confirm.getByTestId("incident-public-note-resend-audience"),
    ).toContainText("Acme Status (up to 1284 email, 3 webhook)");
    // Nothing is written until it is confirmed.
    expect((await fixture(page)).updates).toEqual([]);

    await confirm.getByRole("button", { name: "Retry", exact: true }).click();

    await expect(confirm).toHaveCount(0);
    await expect(badge).not.toHaveText("Notification failed");
    const retry: RecordedWrite = (await fixture(page)).updates[0]!;
    expect(retry.id).toBe(uuid("70000000", 2));
    expect(retry.data).toEqual({
      subscriberNotificationStatusOnNoteCreated: "Pending",
      subscriberNotificationStatusMessage: null,
    });
  });

  test("a note that went out can be resent, after confirming who it reaches", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const badge: Locator = card(page, "Monitoring.").getByTestId(
      "note-notification-status",
    );
    await expect(badge).toHaveText("Subscribers notified");

    await badge.click();
    await page.getByRole("button", { name: "Resend notification" }).click();

    const confirm: Locator = page.getByRole("dialog", {
      name: RESEND_CONFIRM_TITLE,
    });
    await expect(
      confirm.getByTestId("note-notification-resend-description"),
    ).toHaveText(NOTE_RESEND_DESCRIPTION);
    await expect(
      confirm.getByTestId("incident-public-note-resend-audience"),
    ).toContainText("Acme Status (up to 1284 email, 3 webhook)");

    await confirm.getByRole("button", { name: "Resend", exact: true }).click();

    await expect(confirm).toHaveCount(0);
    const resend: RecordedWrite = (await fixture(page)).updates[0]!;
    expect(resend.id).toBe(uuid("70000000", 1));
    expect(resend.data).toEqual({
      subscriberNotificationStatusOnNoteCreated: "Pending",
      subscriberNotificationStatusMessage: null,
    });
  });

  test("cancelling the confirmation sends nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    await card(page, "rotating it now")
      .getByTestId("note-notification-status")
      .click();
    await page.getByRole("button", { name: "Retry notification" }).click();

    const confirm: Locator = page.getByRole("dialog", {
      name: RETRY_CONFIRM_TITLE,
    });
    await confirm.getByRole("button", { name: "Cancel" }).click();

    await expect(confirm).toHaveCount(0);
    expect((await fixture(page)).updates).toEqual([]);
  });

  test("a refused retry keeps the dialog open with the reason", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "fail=resend");
    await card(page, "rotating it now")
      .getByTestId("note-notification-status")
      .click();
    await page.getByRole("button", { name: "Retry notification" }).click();

    const confirm: Locator = page.getByRole("dialog", {
      name: RETRY_CONFIRM_TITLE,
    });
    await confirm.getByRole("button", { name: "Retry", exact: true }).click();

    await expect(
      confirm.getByText(
        "Notifications cannot be resent while the SMTP relay is down.",
      ),
    ).toBeVisible();
    // The note is left as it was.
    await expect(
      card(page, "rotating it now").getByTestId("note-notification-status"),
    ).toHaveText("Notification failed");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Reading the feed
 * ---------------------------------------------------------------------------
 */

test.describe("reading the feed", () => {
  test("groups notes by day and marks where they came from", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);

    const days: Locator = page.getByTestId("notes-day");
    await expect(days).toHaveCount(2);
    await expect(days.nth(0)).toContainText("Today");
    await expect(days.nth(1)).toContainText("Yesterday");
    await expect(card(page, "Our engineers have been paged")).toContainText(
      "via Slack",
    );
    await expect(
      card(page, "We are investigating reports").getByTestId("note-author"),
    ).toHaveText("OneUptime");
    await expect(
      card(page, "rotating it now").getByTestId("note-attachment"),
    ).toHaveCount(2);
  });

  test("searches and sorts", async ({ page }: { page: Page }) => {
    await open(page, INCIDENT_PRIVATE);

    await page.getByTestId("notes-search").fill("renewal");
    await expect(cards(page)).toHaveCount(1);
    await expect(page.getByTestId("notes-summary")).toHaveText("1 match");

    await page.getByTestId("notes-search").fill("");
    await expect(cards(page)).toHaveCount(3);

    await page.getByTestId("notes-sort").click();
    await expect(page.getByTestId("notes-sort")).toHaveText("Oldest first");
    await expect(cards(page).first()).toContainText("Paged the edge on-call.");
  });

  test("pages through a long feed", async ({ page }: { page: Page }) => {
    await open(page, INCIDENT_PUBLIC, "notes=many");

    await expect(cards(page)).toHaveCount(25);
    await page.getByTestId("notes-load-more").click();
    await expect(cards(page)).toHaveCount(34);
    await expect(page.getByTestId("notes-load-more")).toHaveCount(0);
  });

  test("an empty feed invites the first note", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "notes=empty");

    const empty: Locator = page.getByTestId("notes-empty");
    await expect(empty).toContainText("No public updates yet");
    await empty.getByRole("button", { name: "Post the first update" }).click();
    await expect(page.getByTestId("note-composer")).toBeVisible();
  });

  test("a failed load can be retried", async ({ page }: { page: Page }) => {
    await open(page, ALERT_PRIVATE, "fail=list");

    await expect(page.getByTestId("notes-error")).toContainText(
      "The notes service is unavailable.",
    );
  });

  test("the switch moves between private and public notes of the same event", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);

    await page
      .getByTestId("notes-visibility-switch")
      .getByRole("link", { name: "Private" })
      .click();

    await expect(page).toHaveURL(new RegExp(`${INCIDENT_PRIVATE.path}$`));
    await expect(
      page.getByTestId("notes-header").getByRole("heading", {
        name: /Private notes/,
      }),
    ).toBeVisible();
    await expect(cards(page).first()).toContainText(INCIDENT_PRIVATE.firstNote);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Permissions and small screens
 * ---------------------------------------------------------------------------
 */

test.describe("permissions", () => {
  test("a viewer reads notes but is told why they cannot write", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "role=viewer");

    await expect(page.getByTestId("note-composer-locked")).toContainText(
      "You do not have permission to create",
    );
    await expect(page.getByTestId("note-composer-prompt")).toHaveCount(0);

    await openActions(cards(page).first());
    await expect(
      page.getByRole("menuitem", { name: "Edit note" }),
    ).toBeDisabled();
    await expect(
      page.getByRole("menuitem", { name: "Delete note" }),
    ).toBeDisabled();
  });

  test("a project member writes notes through the real permission checks", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "role=member");
    const composer: Locator = await openComposer(page);

    await expect(composer.getByTestId("note-notify-checkbox")).toBeVisible();
    await expect(composer.getByTestId("note-posted-at-button")).toBeVisible();
  });
});

test.describe("small screens", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test("nothing spills sideways on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);

    await expectNoSidewaysScroll(page);

    // Every note keeps its menu inside its card.
    for (const noteCard of await cards(page).all()) {
      const [cardBox, menuBox] = await boxesInOneFrame([
        noteCard.locator("article"),
        noteCard.getByRole("button", { name: "Note actions" }),
      ]);
      expect(menuBox!.x + menuBox!.width).toBeLessThanOrEqual(
        cardBox!.x + cardBox!.width,
      );
    }

    await screenshot(page, "incident-public-notes-mobile");
  });

  /*
   * "The controls of the markdown editor show in two lines" - on a phone
   * they took five, pushing the note itself down the screen. The toolbar
   * keeps one line: the buttons that do not fit are under More formatting.
   */
  test("the composer's toolbar keeps one line, the rest under More formatting", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    const toolbar: Locator = composer.getByTestId("markdown-editor-toolbar");

    expect(await toolbarLayout(toolbar)).toEqual({
      rows: 1,
      spillsPastTheLine: false,
      isOneButtonTall: true,
    });

    const more: Locator = toolbar.getByRole("button", {
      name: "More formatting",
    });
    await expect(more).toBeVisible();
    // The first group is still on the line.
    await expect(toolbar.getByTitle(/^Bold/)).toBeVisible();
    await expect(toolbar.getByTitle("Code Block")).toHaveCount(0);

    await more.click();
    const menu: Locator = page.getByRole("menu");
    await expect(
      menu.getByRole("menuitem", { name: /Code Block/ }),
    ).toBeVisible();

    // The menu opens inside the phone's screen.
    const menuBox: { x: number; width: number } | null =
      await menu.boundingBox();
    expect(menuBox!.x).toBeGreaterThanOrEqual(0);
    expect(menuBox!.x + menuBox!.width).toBeLessThanOrEqual(390);

    /*
     * Once it has faded in, and of the screen as it is: a full-page shot
     * stretches the viewport, which moves a fixed menu off its button.
     */
    await expect(menu).toHaveCSS("opacity", "1");
    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: path.join(
        SCREENSHOTS,
        "incident-public-notes-composer-toolbar-mobile-synthetic.png",
      ),
    });

    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await expect(more).toBeFocused();
  });

  test("a code block picked from More formatting goes in at the cursor and is posted as one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("Run:");

    await composer.getByRole("button", { name: "More formatting" }).click();
    await page
      .getByRole("menu")
      .getByRole("menuitem", { name: /Code Block/ })
      .click();
    // Back in the editor, the block's placeholder selected, as the button leaves it.
    await page.keyboard.type("npm ci");
    await composer.getByTestId("note-submit").click();

    await expect(card(page, "npm ci")).toHaveCount(1);
    expect((await fixture(page)).creates[0]!.data!["note"]).toBe(
      "Run:\n```\nnpm ci\n```",
    );
  });

  /*
   * Who can read a private note, beside Private (#7595): the sentence names
   * the event, so it is longer than "Only your team can see this" was, and
   * longer still in German. On a phone it wraps under the lock - nothing of
   * it cut off or past the composer - and an Arabic page draws the lock on
   * the right, where its sentence starts.
   */
  for (const [language, notesPageCase] of [
    ["en", INCIDENT_PRIVATE],
    ["de", INCIDENT_PRIVATE],
    ["ar", INCIDENT_PRIVATE],
    ["de", notesPage("scheduled-maintenance-private-notes")],
    ["ar", notesPage("scheduled-maintenance-private-notes")],
  ] as Array<[string, NotesPage]>) {
    test(`${language}: the private composer says in full who can read the note, on ${notesPageCase.name}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, notesPageCase, `lang=${language}`);
      const composer: Locator = await openComposer(page);
      const badge: Locator = composer.getByTestId("note-audience");
      const hint: Locator = composer.getByTestId("note-audience-hint");

      // The sentence the language's Dashboard words it with, whole.
      const sentence: string =
        language === "en"
          ? notesPageCase.audienceHint
          : (await dashboardWords(language))[notesPageCase.audienceHint]!;
      expect(sentence).toBeTruthy();
      await expect(hint).toHaveText(sentence);
      await expect(page.locator("html")).toHaveAttribute(
        "dir",
        language === "ar" ? "rtl" : "ltr",
      );

      // Nothing of it is cut off: no box of the badge is narrower than its words.
      expect(
        await badge.evaluate((element: HTMLElement): Array<string> => {
          return [element, ...Array.from(element.querySelectorAll("span"))]
            .filter((part: Element): boolean => {
              return part.scrollWidth > part.clientWidth + 1;
            })
            .map((part: Element): string => {
              return part.textContent || "";
            });
        }),
      ).toEqual([]);

      const [composerBox, badgeBox, lockBox, hintBox] = await boxesInOneFrame([
        composer,
        badge,
        badge.locator("svg").first(),
        hint,
      ]);

      // Inside the composer, and so on the phone's screen.
      expect(badgeBox!.x).toBeGreaterThanOrEqual(composerBox!.x);
      expect(badgeBox!.x + badgeBox!.width).toBeLessThanOrEqual(
        composerBox!.x + composerBox!.width + 0.5,
      );
      expect(hintBox!.x + hintBox!.width).toBeLessThanOrEqual(
        badgeBox!.x + badgeBox!.width + 0.5,
      );
      // The lock where the sentence starts: on the left, or on the right in Arabic.
      if (language === "ar") {
        expect(lockBox!.x).toBeGreaterThan(hintBox!.x);
      } else {
        expect(lockBox!.x).toBeLessThan(hintBox!.x);
      }
      // The lock keeps its size beside a sentence of two lines.
      expect(Math.round(lockBox!.width)).toBe(14);

      await expectNoSidewaysScroll(page);
      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await badge.screenshot({
        path: path.join(
          SCREENSHOTS,
          `${notesPageCase.name}-audience-${language}-mobile-synthetic.png`,
        ),
      });
    });
  }
});

/*
 * The closed composer's row and the open composer's footer, on a laptop and
 * a tablet (#7595). At 1280 px the row drew the whole "Private · Only people
 * who can see this incident can read this" beside Templates and Draft with
 * AI, and cut the prompt down to its first word: the row now says Private in
 * a chip, and who can read the note when it is hovered. In a tablet's
 * narrower column the footer squeezed its tools into three rows and broke
 * the submit button's label in two ("Add / note"): the buttons now take a
 * row of their own when the tools leave them no room.
 */
test.describe("the composer on a laptop and a tablet", () => {
  for (const language of ["en", "de"]) {
    test(`${language}: at 1280 px the prompt is whole, beside a Private chip that says who can read on hover`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 1280, height: 900 });
      await open(page, INCIDENT_PRIVATE, `lang=${language}`);
      const words: Record<string, string> =
        language === "en" ? {} : await dashboardWords(language);
      const say: (key: string) => string = (key: string): string => {
        return language === "en" ? key : words[key]!;
      };

      const prompt: Locator = page.getByTestId("note-composer-prompt");
      const promptText: Locator = prompt.getByText(
        say("Write a private note…"),
        { exact: true },
      );
      const chip: Locator = prompt.getByTestId("note-audience-chip");

      await expect(promptText).toBeVisible();
      await expect(chip).toBeVisible();
      await expect(prompt.getByTestId("note-audience")).toHaveCount(0);

      // The prompt is whole: none of its words are cut off.
      expect(
        await promptText.evaluate((element: HTMLElement): number => {
          return element.scrollWidth - element.clientWidth;
        }),
      ).toBeLessThanOrEqual(1);

      // On screen the chip is one word on one line; the sentence is read out.
      await expect(chip.locator(":scope > span:not(.sr-only)")).toHaveText(
        say("Private"),
      );
      await expect(chip.locator(".sr-only")).toHaveText(
        say(INCIDENT_PRIVATE.audienceHint),
      );
      const [chipBox] = await boxesInOneFrame([chip]);
      expect(chipBox!.height).toBeLessThanOrEqual(32);

      await chip.hover();
      await expect(page.getByRole("tooltip")).toHaveText(
        say(INCIDENT_PRIVATE.audienceHint),
      );

      await expectNoSidewaysScroll(page);
      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await prompt.screenshot({
        path: path.join(
          SCREENSHOTS,
          `incident-private-notes-prompt-${language}-1280-synthetic.png`,
        ),
      });
    });
  }

  /*
   * Beside a record's side menu a 768 px window leaves the row some 420 px:
   * the prompt sat beside Templates and Draft with AI and was cut down to
   * its first word ("Eine …"). The row is laid out by its own width now, so
   * there the actions go under a whole prompt, and on a German phone they
   * wrap rather than break Draft with AI's label in two.
   */
  for (const [language, width] of [
    ["en", 768],
    ["de", 768],
    ["de", 390],
  ] as Array<[string, number]>) {
    test(`${language}: at ${width} px the prompt is whole, with its actions under it, each on one line`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: width, height: 900 });
      await open(page, INCIDENT_PRIVATE, `lang=${language}`);
      const words: Record<string, string> =
        language === "en" ? {} : await dashboardWords(language);
      const prompt: Locator = page.getByTestId("note-composer-prompt");
      const promptText: Locator = prompt.getByText(
        language === "en"
          ? "Write a private note…"
          : words["Write a private note…"]!,
        { exact: true },
      );
      const actions: Locator = prompt.getByTestId(
        "note-composer-prompt-actions",
      );

      await expect(promptText).toBeVisible();
      expect(
        await promptText.evaluate((element: HTMLElement): number => {
          return element.scrollWidth - element.clientWidth;
        }),
      ).toBeLessThanOrEqual(1);

      const [textBox, actionsBox] = await boxesInOneFrame([
        promptText,
        actions,
      ]);
      expect(actionsBox!.y).toBeGreaterThanOrEqual(
        textBox!.y + textBox!.height,
      );

      // No action's words run out of its button, across or down.
      const buttons: Array<Locator> = await actions.getByRole("button").all();
      expect(buttons.length).toBeGreaterThanOrEqual(2);
      for (const button of buttons) {
        expect(
          await button.evaluate((element: HTMLElement): Array<number> => {
            return [
              element.scrollWidth - element.clientWidth,
              element.scrollHeight - element.clientHeight,
            ];
          }),
        ).toEqual([0, 0]);
      }

      // The chip waits for a wide screen; the open composer says it in full.
      await expect(prompt.getByTestId("note-audience-chip")).toBeHidden();
      await expectNoSidewaysScroll(page);
      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await prompt.screenshot({
        path: path.join(
          SCREENSHOTS,
          `incident-private-notes-prompt-${language}-${width}-synthetic.png`,
        ),
      });
    });
  }

  for (const [language, width, notesPageCase] of [
    ["en", 768, INCIDENT_PRIVATE],
    ["de", 1024, INCIDENT_PRIVATE],
    ["de", 390, INCIDENT_PUBLIC],
  ] as Array<[string, number, NotesPage]>) {
    test(`${language}: at ${width} px the submit button's label is one line, inside the composer, on ${notesPageCase.name}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: width, height: 900 });
      await open(page, notesPageCase, `lang=${language}`);
      const composer: Locator = await openComposer(page);
      const submit: Locator = composer.getByTestId("note-submit");
      const tools: Locator = composer.getByTestId("note-composer-tools");

      const [composerBox, submitBox, toolsBox, buttonsBox] =
        await boxesInOneFrame([
          composer,
          submit,
          tools,
          composer.getByTestId("note-composer-buttons"),
        ]);

      // The label is one line of words, and the button is in the composer.
      expect(await buttonWordLines(submit)).toHaveLength(1);
      expect(submitBox!.x).toBeGreaterThanOrEqual(composerBox!.x);
      expect(submitBox!.x + submitBox!.width).toBeLessThanOrEqual(
        composerBox!.x + composerBox!.width + 0.5,
      );
      // The buttons keep to the end of the composer's last row.
      expect(buttonsBox!.y).toBeGreaterThanOrEqual(toolsBox!.y);
      expect(
        composerBox!.x + composerBox!.width - (submitBox!.x + submitBox!.width),
      ).toBeLessThanOrEqual(24);

      if (width >= 768) {
        // The tools are one row, as tall as one of them.
        expect(toolsBox!.height).toBeLessThanOrEqual(36);
      }

      await expectNoSidewaysScroll(page);
      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await composer.screenshot({
        path: path.join(
          SCREENSHOTS,
          `${notesPageCase.name}-composer-${language}-${width}-synthetic.png`,
        ),
      });
    });
  }
});

/*
 * The lines a button's words are drawn on, one box per line. The shared
 * Button (the composer's Post since #9195) writes its words straight into
 * the button, beside its icon and its keys' chip, in no element of their
 * own: they are read from the button's own text.
 */
async function buttonWordLines(button: Locator): Promise<Array<FrameBox>> {
  return joinPiecesByLine(
    await button.evaluate((element: HTMLElement): Array<FrameBox> => {
      const pieces: Array<FrameBox> = [];

      for (const node of Array.from(element.childNodes)) {
        if (
          node.nodeType !== Node.TEXT_NODE ||
          !(node.textContent || "").trim()
        ) {
          continue;
        }

        const range: Range = document.createRange();
        range.selectNodeContents(node);

        for (const rect of Array.from(range.getClientRects())) {
          pieces.push({
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
          });
        }
      }

      return pieces;
    }),
  );
}

// A Dashboard locale file, as the fixture's page reads it.
async function dashboardWords(
  language: string,
): Promise<Record<string, string>> {
  return JSON.parse(
    await fs.readFile(
      path.resolve(
        __dirname,
        `../../App/FeatureSet/Dashboard/src/Locales/${language}.json`,
      ),
      "utf8",
    ),
  ) as Record<string, string>;
}

/*
 * The rows the toolbar's buttons sit on, whether any reaches past the end of
 * the toolbar's line, and whether the bar is one button tall.
 */
async function toolbarLayout(toolbar: Locator): Promise<{
  rows: number;
  spillsPastTheLine: boolean;
  isOneButtonTall: boolean;
}> {
  return toolbar.evaluate(
    (
      element: HTMLElement,
    ): {
      rows: number;
      spillsPastTheLine: boolean;
      isOneButtonTall: boolean;
    } => {
      const line: HTMLElement = element.querySelector(
        "[data-testid='markdown-editor-toolbar-line']",
      ) as HTMLElement;
      const buttons: Array<DOMRect> = Array.from(
        element.querySelectorAll("button"),
      ).map((button: HTMLButtonElement): DOMRect => {
        return button.getBoundingClientRect();
      });
      const lineRight: number = line.getBoundingClientRect().right;

      return {
        rows: new Set(
          buttons.map((box: DOMRect): number => {
            return Math.round(box.top + box.height / 2);
          }),
        ).size,
        spillsPastTheLine: buttons.some((box: DOMRect): boolean => {
          return box.right > lineRight + 0.5;
        }),
        // A 32px row in the bar's 8px padding, and its border.
        isOneButtonTall: element.getBoundingClientRect().height < 56,
      };
    },
  );
}

/*
 * ---------------------------------------------------------------------------
 * Screenshots (pinned clock, synthetic data)
 * ---------------------------------------------------------------------------
 */

test.describe("screenshots", () => {
  for (const notesPageCase of PAGES) {
    test(`${notesPageCase.name} full page`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, notesPageCase);
      await screenshot(page, notesPageCase.name);
    });
  }

  test("composer with a template menu open", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);
    const composer: Locator = await openComposer(page);
    await page.keyboard.type("We are rolling out a fix.");
    await composer.getByTestId("note-template-menu-button").click();
    await expect(page.getByTestId("note-template-menu")).toBeVisible();
    await screenshot(page, "incident-public-notes-composer");
  });
});

/*
 * ---------------------------------------------------------------------------
 * A private incident or episode takes no public notes
 * ---------------------------------------------------------------------------
 *
 * It is on no status page and tells no subscriber, so a public note on it
 * would reach nobody it was written for (Common/Types/StatusPage/
 * PrivateRecordPublicNotes). Its Public Notes page says so where the
 * composer was, with the way to its private notes; the public notes it
 * already has stay, to read and edit, with nothing that tells subscribers.
 */

test.describe("a private incident or episode", () => {
  const INCIDENT_EPISODE_PUBLIC: NotesPage = notesPage(
    "incident-episode-public-notes",
  );

  test("the incident's public notes page takes no new public note, says why, and leads to its private notes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "private=1");

    const lock: Locator = page.getByTestId("note-composer-private-event");
    await expect(lock).toContainText(
      "This incident is private, so public notes cannot be added to it. Use a private note.",
    );
    await expect(page.getByTestId("note-composer-prompt")).toHaveCount(0);
    await expect(page.getByTestId("notes-description")).toHaveText(
      "Customer-facing updates about this incident. While it is private, no status page shows them.",
    );

    // The public notes it already has are still there, to read.
    await expect(cards(page).first()).toContainText(INCIDENT_PUBLIC.firstNote);

    await lock.getByRole("link", { name: "Add Private Note" }).click();
    await page.waitForURL((url: URL): boolean => {
      return url.pathname === INCIDENT_PRIVATE.path;
    });
    expect(new URL(page.url()).searchParams.get("compose")).toBe("1");

    // One click: the private notes, their composer open, the cursor in it.
    const composer: Locator = page.getByTestId("note-composer");
    await expect(composer).toBeVisible();
    await expect(page.getByTestId("note-composer-prompt")).toHaveCount(0);
    await expect(composer.getByTestId("note-audience")).toHaveText(
      "Private·Only people who can see this incident can read this",
    );
    await expect(composer.locator('[contenteditable="true"]')).toBeFocused();
    await expect(cards(page).first()).toContainText(INCIDENT_PRIVATE.firstNote);
    expect((await fixture(page)).creates).toEqual([]);

    await page.keyboard.type("Rolled back the 14:02 deploy.");
    await composer.getByTestId("note-submit").click();
    await expect(cards(page).first()).toContainText(
      "Rolled back the 14:02 deploy.",
    );
    expect(
      (await fixture(page)).creates.map((entry: RecordedWrite) => {
        return entry.modelName;
      }),
    ).toEqual(["IncidentInternalNote"]);
  });

  test("a public note it already has is edited without asking to tell subscribers", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "private=1");
    const noteCard: Locator = card(page, "rotating it now");

    await openActions(noteCard);
    await page.getByRole("menuitem", { name: "Edit note" }).click();

    const composer: Locator = noteCard.getByTestId("note-edit-composer");
    await expect(composer).toBeVisible();
    await expect(composer.getByTestId("note-notify-checkbox")).toHaveCount(0);
    // Still a public note, but no status page shows it while it is private.
    await expect(composer.getByTestId("note-audience")).toHaveText(
      "Public·Not shown while this incident is private",
    );

    await composer.locator('[contenteditable="true"]').first().click();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" Rotation complete.");
    await composer.getByTestId("note-submit").click();

    await expect(noteCard.getByTestId("note-edit-composer")).toHaveCount(0);
    await expect(noteCard.getByTestId("note-body")).toContainText(
      "Rotation complete.",
    );

    const update: RecordedWrite = (await fixture(page)).updates.find(
      (entry: RecordedWrite) => {
        return entry.modelName === "IncidentPublicNote";
      },
    )!;
    expect(String(update.data!["note"])).toContain("Rotation complete.");
    expect(update.miscDataProps?.["notifySubscribersOfUpdate"]).not.toBe(true);
  });

  test("a public note's notification is not offered to be sent again, nor retried", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "private=1");
    const sent: Locator = card(page, "Monitoring.").getByTestId(
      "note-notification-status",
    );
    await expect(sent).toHaveText("Subscribers notified");

    await sent.click();
    await expect(
      page.getByRole("button", { name: "Resend notification" }),
    ).toHaveCount(0);
    await page.keyboard.press("Escape");

    // A failed one still says what happened, and offers no Retry.
    const failed: Locator = card(page, "rotating it now").getByTestId(
      "note-notification-status",
    );
    await expect(failed).toHaveText("Notification failed");

    await failed.click();
    await expect(
      page.getByText("1,284 subscribers were not notified."),
    ).toBeVisible();
    await expect(
      page.getByRole("button", { name: "Retry notification" }),
    ).toHaveCount(0);

    expect((await fixture(page)).updates).toEqual([]);
  });

  test("a public note it already has is deleted without claiming to leave a status page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "private=1");
    const noteCard: Locator = card(page, "rotating it now");

    await openActions(noteCard);
    await page.getByRole("menuitem", { name: "Delete note" }).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Delete this public note?",
    });
    // On no status page while the incident is private: none to leave.
    await expect(dialog).toContainText(
      "The note will be permanently deleted. This cannot be undone.",
    );
    await expect(dialog).not.toContainText("status page");
    await dialog.getByRole("button", { name: "Delete note" }).click();

    await expect(card(page, "rotating it now")).toHaveCount(0);
    expect((await fixture(page)).deletes).toEqual([
      {
        modelName: "IncidentPublicNote",
        id: uuid("70000000", 2),
      },
    ]);
  });

  test("its private notes are written as always", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PRIVATE, "private=1");
    const composer: Locator = await openComposer(page);

    await page.keyboard.type("Rolled back the 14:02 deploy.");
    await composer.getByTestId("note-submit").click();

    await expect(cards(page).first()).toContainText(
      "Rolled back the 14:02 deploy.",
    );
    expect(
      (await fixture(page)).creates.map((entry: RecordedWrite) => {
        return entry.modelName;
      }),
    ).toEqual(["IncidentInternalNote"]);
  });

  test("the episode's public notes page says the same for the episode", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_EPISODE_PUBLIC, "private=1");

    await expect(page.getByTestId("note-composer-private-event")).toContainText(
      "This episode is private, so public notes cannot be added to it. Use a private note.",
    );
    await expect(page.getByTestId("note-composer-prompt")).toHaveCount(0);
    await expect(page.getByTestId("notes-description")).toHaveText(
      "Customer-facing updates about this episode. While it is private, no status page shows them.",
    );
    await expect(cards(page).first()).toContainText(
      INCIDENT_EPISODE_PUBLIC.firstNote,
    );
  });

  test("an incident that is not private takes public notes as always", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC);

    await expect(page.getByTestId("note-composer-private-event")).toHaveCount(
      0,
    );
    await expect(page.getByTestId("note-composer-prompt")).toBeVisible();
  });

  test("screenshots of the private incident's and episode's public notes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "private=1");
    await screenshot(page, "incident-public-notes-private-incident");

    await page.setViewportSize({ width: 390, height: 844 });
    await open(page, INCIDENT_PUBLIC, "private=1");
    await screenshot(page, "incident-public-notes-private-incident-phone");

    await page.setViewportSize({ width: 1440, height: 1000 });
    await open(page, INCIDENT_EPISODE_PUBLIC, "private=1");
    await screenshot(page, "incident-episode-public-notes-private-episode");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Links and quotes in a note
 * ---------------------------------------------------------------------------
 *
 * A customer's feedback: a link in a note - the file a saved Slack message
 * carried - took over the OneUptime tab, and quoted text showed an amber
 * exclamation mark, as if it were a warning. ?notes=links-and-quotes puts a
 * note like that on top of incident #1042's private notes: a quote, the
 * message's file, a callout, a link to alert #311's notes, one to the docs
 * and a link long enough to wrap on a phone. The feed draws the same note
 * through the same viewer (packages/E2E/EventOverview, ?feed=).
 */

const SLACK_FILE_URL: string =
  "https://acme.slack.com/files/U0123ABCD/F0123ABCD/image.png";
const QUOTED_WORDS: string = "They said the payment provider is degraded";
const LONG_LINK: string =
  "https://grafana.acme-commerce.example/d/checkout-api-latency-overview/checkout-api-latency?orgId=1&from=now-6h&to=now&var-region=eu-west-1";

function savedNote(page: Page): Locator {
  return card(page, QUOTED_WORDS);
}

function noteBody(page: Page): Locator {
  return savedNote(page).getByTestId("note-body");
}

async function openSavedNote(page: Page, query: string = ""): Promise<void> {
  await open(
    page,
    INCIDENT_PRIVATE,
    ["notes=links-and-quotes", query].filter(Boolean).join("&"),
  );
  await expect(savedNote(page)).toBeVisible();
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

async function screenshotNote(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await savedNote(page).screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
  });
}

test.describe("links and quotes in a note", () => {
  test("the file a saved Slack message carried opens in a new tab, and the notes stay open", async ({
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
    await openSavedNote(page);

    const fileLink: Locator = noteBody(page).getByRole("link", {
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

    // The notes are still open, where they were.
    expect(new URL(page.url()).pathname).toBe(INCIDENT_PRIVATE.path);
    await expect(savedNote(page)).toBeVisible();
    await tab.close();
  });

  test("a link to another page of the dashboard stays in the tab; one to the docs opens a new one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSavedNote(page);

    const alertLink: Locator = noteBody(page).getByRole("link", {
      name: "ALT-311",
    });
    const docsLink: Locator = noteBody(page).getByRole("link", {
      name: "failover runbook",
    });

    await expect(docsLink).toHaveAttribute("target", "_blank");
    await expect(docsLink).toHaveAttribute("rel", "noopener noreferrer");
    await expect(docsLink).toHaveAttribute(
      "aria-description",
      "Opens in a new tab",
    );

    await expect(alertLink).not.toHaveAttribute("target", /.*/);
    await expect(alertLink).not.toHaveAttribute("rel", /.*/);
    await expect(alertLink).not.toHaveAttribute("aria-description", /.*/);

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
      page.waitForURL(`**${ALERT_PRIVATE.path}`),
      alertLink.click(),
    ]);
    await expect(page.getByTestId("event-notes")).toBeVisible({
      timeout: 30000,
    });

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
    await openSavedNote(page);

    const quote: Locator = noteBody(page)
      .locator("blockquote")
      .filter({ hasText: QUOTED_WORDS });

    await expect(quote).toBeVisible();
    await expect(quote.locator("svg")).toHaveCount(0);
    await expect(quote).not.toHaveAttribute("role", /.*/);

    expect(
      await computedStyleOf(quote, [
        "border-left-width",
        "border-left-color",
        "border-top-width",
        "background-color",
        "padding-left",
      ]),
    ).toEqual({
      "border-left-width": "3px",
      // border-gray-300, as the editor the note is written in draws a quote.
      "border-left-color": "rgb(209, 213, 219)",
      "border-top-width": "0px",
      "background-color": "rgba(0, 0, 0, 0)",
      "padding-left": "12px",
    });
    // text-gray-600: a shade lighter than the note's own words (gray-700).
    expect(await colorOf(quote.locator("p"))).toBe("rgb(75, 85, 99)");
    expect(
      await colorOf(
        noteBody(page).locator("p").filter({ hasText: "It started with" }),
      ),
    ).toBe("rgb(55, 65, 81)");
  });

  test("a callout the note asked for is a panel with its sign, its marker not shown", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSavedNote(page);

    const callout: Locator = noteBody(page).getByRole("note", {
      name: "Warning",
    });

    await expect(callout).toBeVisible();
    await expect(callout).toHaveAttribute("data-callout", "warning");
    await expect(callout.locator("svg")).toBeVisible();
    await expect(callout).toContainText(
      "Do not restart the primary. Fail over to the replica first.",
    );
    await expect(noteBody(page)).not.toContainText("[!WARNING]");
    expect(
      await computedStyleOf(callout, ["background-color", "border-top-color"]),
    ).toEqual({
      // bg-amber-50 and border-amber-200.
      "background-color": "rgb(255, 251, 235)",
      "border-top-color": "rgb(253, 230, 138)",
    });

    await screenshotNote(page, "incident-private-notes-links-and-quotes");
  });

  test("in the dark theme the quote and the callout take the theme's colours", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSavedNote(page, "theme=dark");

    const quote: Locator = noteBody(page)
      .locator("blockquote")
      .filter({ hasText: QUOTED_WORDS });

    expect(await computedStyleOf(quote, ["border-left-color"])).toEqual({
      "border-left-color": "rgb(100, 116, 139)",
    });
    expect(await colorOf(quote.locator("p"))).toBe("rgb(203, 213, 225)");
    expect(
      await computedStyleOf(
        noteBody(page).getByRole("note", { name: "Warning" }),
        ["background-color"],
      ),
    ).toEqual({ "background-color": "rgba(120, 53, 15, 0.32)" });

    await screenshotNote(page, "incident-private-notes-links-and-quotes-dark");
  });

  test.describe("on a phone", () => {
    test.use({ viewport: { width: 390, height: 844 } });

    test("a long link wraps inside its note instead of running past its edge", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openSavedNote(page);

      const body: Locator = noteBody(page);
      const longLink: Locator = body.getByRole("link", {
        name: LONG_LINK,
        exact: true,
      });
      // The paragraph the link is in: the width the note's text may take.
      const paragraph: Locator = body.locator("p").filter({
        has: page.getByRole("link", { name: LONG_LINK, exact: true }),
      });

      await longLink.scrollIntoViewIfNeeded();

      const paragraphBox: Box = await boxOf(paragraph);
      const lineRights: Array<number> = await longLink.evaluate(
        (element: Element): Array<number> => {
          return Array.from(element.getClientRects()).map(
            (rect: DOMRect): number => {
              return rect.right;
            },
          );
        },
      );

      // Several lines, every one of them inside the note's text.
      expect(lineRights.length).toBeGreaterThan(2);
      for (const right of lineRights) {
        expect(right).toBeLessThanOrEqual(
          paragraphBox.x + paragraphBox.width + 0.5,
        );
      }
      expect(
        await paragraph.evaluate((element: Element): number => {
          return element.scrollWidth - element.clientWidth;
        }),
      ).toBeLessThanOrEqual(0);
      await expectNoSidewaysScroll(page);

      await screenshotNote(
        page,
        "incident-private-notes-links-and-quotes-mobile",
      );
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * A write the server could not explain (#7680)
 * ---------------------------------------------------------------------------
 *
 * A note's edit, its delete and an approver's Approve that fail as a server
 * that could not explain it does (?unexplained=, a 500 with its reference)
 * say first what failed, in the reader's language - "Couldn't save your
 * changes.", "Couldn't delete the note.", "Couldn't approve the note." -
 * then why and what to do next, with the reference to give and its copy
 * button. Only a post could fail so in a browser (#7677's note-post-fail);
 * the others were held to it in jest alone. Read on a Persian page, which
 * reads from the right, where an English sentence left in it would read
 * backwards.
 */

// The reference a ?unexplained= failure names (Fixture.js).
const FAILED_WRITE_REFERENCE: string = "5e1c9a7d";

// The newest public note on #1042 when ?approval=waiting: Sam's, waiting for an approver.
const WAITING_NOTE_TEXT: string = "Card payments in the EU work again.";

test.describe("a write the server could not explain, in Persian (#7680)", () => {
  // What a failure nobody explained says, as a Persian page draws it.
  const expectExplained: (
    where: Locator,
    whatFailed: string,
    words: Record<string, string>,
  ) => Promise<void> = async (
    where: Locator,
    whatFailed: string,
    words: Record<string, string>,
  ): Promise<void> => {
    expect(words[whatFailed], whatFailed).toBeTruthy();
    await expect(where.getByTestId("error-what-failed")).toHaveText(
      words[whatFailed]!,
    );
    await expect(where.getByTestId("error-why-and-next")).toContainText(
      words["The server ran into a problem it could not explain."]!,
    );

    // The reference as written, left to right, with its copy button.
    const reference: Locator = where.getByTestId("error-reference");
    await expect(reference.locator("code")).toHaveText(FAILED_WRITE_REFERENCE);
    await expect(reference.locator("code")).toHaveAttribute("dir", "ltr");
    await expect(reference.getByRole("button")).toBeVisible();

    // No English left in it: neither what failed, nor the server's sentence.
    for (const english of [
      whatFailed,
      "This did not finish.",
      "The server ran into a problem",
      "so this did not finish",
    ]) {
      await expect(where).not.toContainText(english);
    }
  };

  test("an edit says the changes were not saved, keeps what was typed, and gives the reference", async ({
    page,
  }: {
    page: Page;
  }) => {
    const words: Record<string, string> = await dashboardWords("fa");

    await open(page, INCIDENT_PUBLIC, "lang=fa&unexplained=update");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");

    const noteCard: Locator = card(page, "rotating it now");
    await noteCard
      .getByRole("button", { name: words["Note actions"]! })
      .click();
    await page.getByRole("menuitem", { name: words["Edit note"]! }).click();

    const composer: Locator = noteCard.getByTestId("note-edit-composer");
    await expect(composer).toBeVisible();
    await composer.locator('[contenteditable="true"]').first().click();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" Rotation complete.");
    await composer.getByTestId("note-submit").click();

    const error: Locator = composer.getByTestId("note-composer-error");
    await expect(error).toBeVisible();
    await expectExplained(error, "Couldn't save your changes.", words);

    // The edit stays open, with what was typed, to save again.
    await expect(composer).toContainText("Rotation complete.");
    expect((await fixture(page)).updates).toHaveLength(1);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "note-edit-unexplained-fa");
  });

  test("a delete says the note was not deleted, in its dialog, with the reference", async ({
    page,
  }: {
    page: Page;
  }) => {
    const words: Record<string, string> = await dashboardWords("fa");

    await open(page, INCIDENT_PRIVATE, "lang=fa&unexplained=delete");

    const noteCard: Locator = card(page, "Paged the edge on-call.");
    await noteCard
      .getByRole("button", { name: words["Note actions"]! })
      .click();
    await page.getByRole("menuitem", { name: words["Delete note"]! }).click();

    const dialog: Locator = page.getByRole("dialog");
    await expect(dialog).toContainText(words["Delete this private note?"]!);
    await dialog.getByRole("button", { name: words["Delete note"]! }).click();

    await expectExplained(
      dialog.getByTestId("modal-error"),
      "Couldn't delete the note.",
      words,
    );

    // The note is still there, and so is the dialog, to try again.
    await expect(dialog).toBeVisible();
    await expect(card(page, "Paged the edge on-call.")).toHaveCount(1);
    expect((await fixture(page)).deletes).toHaveLength(1);
    await screenshot(page, "note-delete-unexplained-fa");
  });

  test("an approval says the note was not approved, in its dialog, with the reference", async ({
    page,
  }: {
    page: Page;
  }) => {
    const words: Record<string, string> = await dashboardWords("fa");

    await open(
      page,
      INCIDENT_PUBLIC,
      "lang=fa&approval=waiting&unexplained=approve",
    );

    const noteCard: Locator = card(page, WAITING_NOTE_TEXT);
    await expect(noteCard.getByTestId("note-approval-waiting")).toBeVisible();
    await noteCard.getByTestId("note-approval-approve").click();

    const dialog: Locator = page.getByRole("dialog");
    await expect(dialog).toContainText(words["Approve this public note?"]!);
    await dialog
      .getByRole("button", { name: words["Approve and publish"]! })
      .click();

    await expectExplained(
      dialog.getByTestId("modal-error"),
      "Couldn't approve the note.",
      words,
    );

    // Still waiting, for another try.
    await expect(noteCard.getByTestId("note-approval-waiting")).toBeVisible();
    await screenshot(page, "note-approve-unexplained-fa");
  });

  test("an approval that goes through publishes the note, so the fixture's approval is the product's", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT_PUBLIC, "approval=waiting");

    const noteCard: Locator = card(page, WAITING_NOTE_TEXT);
    await expect(noteCard.getByTestId("note-approval-waiting")).toBeVisible();
    await noteCard.getByTestId("note-approval-approve").click();

    const dialog: Locator = page.getByRole("dialog");
    await dialog.getByRole("button", { name: "Approve and publish" }).click();

    await expect(dialog).toHaveCount(0);
    await expect(
      card(page, WAITING_NOTE_TEXT).getByTestId("note-approval-waiting"),
    ).toHaveCount(0);
    expect(
      (await fixture(page)).apiRequests.filter(
        (request: { url: string }): boolean => {
          return request.url.endsWith("/approve");
        },
      ),
    ).toHaveLength(1);
  });

  test("on a phone, in the dark theme, the delete's failure fits its dialog", async ({
    page,
  }: {
    page: Page;
  }) => {
    const words: Record<string, string> = await dashboardWords("fa");

    await page.setViewportSize({ width: 390, height: 844 });
    await open(page, INCIDENT_PRIVATE, "lang=fa&theme=dark&unexplained=delete");

    const noteCard: Locator = card(page, "Paged the edge on-call.");
    await noteCard
      .getByRole("button", { name: words["Note actions"]! })
      .click();
    await page.getByRole("menuitem", { name: words["Delete note"]! }).click();

    const dialog: Locator = page.getByRole("dialog");
    await dialog.getByRole("button", { name: words["Delete note"]! }).click();

    const alert: Locator = dialog.getByTestId("modal-error");
    await expectExplained(alert, "Couldn't delete the note.", words);

    // Nothing of it reaches past the dialog.
    expect(
      await alert.evaluate((element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      }),
    ).toBeLessThanOrEqual(0);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "note-delete-unexplained-fa-dark-phone");
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German and Arabic whole, parsed on every page load of every test. English
 * is in the bundle now, and each other language a chunk of its own, loaded
 * only by a page drawn in it (SuiteHelpers/FixtureLocales.js), built as the
 * Dashboard ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "ar", "fa"],
  address: (language: string): string => {
    return language === "en"
      ? `${INCIDENT}/public-notes`
      : `${INCIDENT}/public-notes?lang=${language}`;
  },
});
