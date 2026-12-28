import { expect, Locator, Page, Route, test } from "@playwright/test";
import fs from "fs";
import fsPromises from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import {
  dashboardWord,
  describePageLanguages,
} from "../SuiteHelpers/LocaleChunks";
import { withUnit } from "../SuiteHelpers/NoBreakSpaces";
import { dropdownControlOf } from "../SuiteHelpers/Dropdowns";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * A resource's Overview drawn with ResourceOverview - a service's, a
 * database's, a queue's and a serverless function's - in a browser, against
 * the offline fixture (ResourceOverviews/Fixture).
 *
 * #5298 merged with its UI review unfinished; the review finished here:
 *
 *   - the Details card ends with the record's ID line, as every details
 *     card does, where a service's, a database's and a queue's card led
 *     with a 36-character "Service ID" row; a database's and a queue's link
 *     to their Settings page, as the others' do;
 *   - the labels are a phone's card only: from 640px the page's header
 *     lists them, and the card under Details said them a second time;
 *   - a long value wraps inside its row, a name after its own dots and
 *     slashes, and words are set in words, not in monospace;
 *   - the description is the hero's line, under the name, two lines at
 *     most, at every width - it was the Details card's line, which a card
 *     hides on a phone;
 *   - the hero's controls keep to the row's end when they wrap from 768px,
 *     as every other resource hero's do - they wrapped to the left - and
 *     to its other end on a right-to-left page.
 *
 * Read the way a person reads them: at a phone's, a tablet's (beside the
 * side menu) and a laptop's width, light and dark, in German and right to
 * left. The fixture records every read; nothing it does not model may be
 * asked for.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const SERVICE_ID: string = "71000000-0000-4000-8000-000000000001";
const DATABASE_ID: string = "73000000-0000-4000-8000-000000000001";
const QUEUE_ID: string = "74000000-0000-4000-8000-000000000001";
const FUNCTION_ID: string = "77000000-0000-4000-8000-000000000001";

const SERVICE_PAGE: string = `/dashboard/${PROJECT_ID}/service/${SERVICE_ID}`;
const DATABASE_PAGE: string = `/dashboard/${PROJECT_ID}/databases/${DATABASE_ID}`;
const QUEUE_PAGE: string = `/dashboard/${PROJECT_ID}/queues/${QUEUE_ID}`;
const FUNCTION_PAGE: string = `/dashboard/${PROJECT_ID}/serverless/${FUNCTION_ID}`;

const DESCRIPTION: string =
  "Takes the basket to an order: prices it, reserves stock and charges the card.";
const LONG_DESCRIPTION: string =
  "Reserves stock for every basket across the three EU warehouses, releases it when an order is cancelled, and reconciles the counts each night against the warehouse management system's own export.";
// Its last word, which Show more brings into view.
const LONG_DESCRIPTION_END: RegExp = /export\.$/;
// A service named as a Kubernetes rollout names it (?resource=long).
const LONG_SERVICE_NAME: string =
  "inventory-reservation-service-eu-west-2-canary-blue";
const DESCRIPTION_TOGGLE: string = "resource-hero-description-toggle";

const LABELS: Array<string> = ["payments", "production", "team-checkout"];

const PHONE: { width: number; height: number } = { width: 390, height: 844 };
const TABLET: { width: number; height: number } = { width: 768, height: 1024 };
const LAPTOP: { width: number; height: number } = { width: 1280, height: 900 };

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/resource-overviews-ui",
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

// The Dashboard's Persian words, as the fixture draws them with ?lang=fa.
const PERSIAN: Record<string, string> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../App/FeatureSet/Dashboard/src/Locales/fa.json",
    ),
    "utf8",
  ),
) as Record<string, string>;

/*
 * Each Overview's Details labels, in English, in the order a busy resource
 * of the fixture's draws them (#5307's follow-up: one casing, Title Case,
 * as every details card's labels are).
 */
const DETAIL_LABELS: Array<[string, Array<string>]> = [
  [
    "service",
    [
      "Technology",
      "Runtime",
      "Service Version",
      "Deployment Environment",
      "Service Namespace",
      "Cloud Provider",
      "Cloud Platform",
      "Cloud Region",
      "Cloud Account ID",
    ],
  ],
  [
    "database",
    [
      "Engine (db.system.name)",
      "Version",
      "Discovered From",
      "Endpoints",
      "Engine Metrics",
    ],
  ],
  [
    "queue",
    [
      "Messaging System",
      "Destination",
      "Broker Address",
      "Discovered From",
      "Queue Identifier",
    ],
  ],
];

// What each Details card says its rows are, under its title.
const DETAILS_LINES: Record<string, string> = {
  service: "Metadata captured from OpenTelemetry resource attributes.",
  database:
    "Its engine and endpoints, where OneUptime found it, and its engine metrics.",
  queue:
    "Its broker and destination, where OneUptime found it, and its broker metrics.",
};

/*
 * Title Case: each word after the first starts with a capital, but for the
 * short words Title Case keeps small. What is in brackets is the attribute
 * the value is read from, as the telemetry names it.
 */
const SMALL_WORDS: Array<string> = ["a", "and", "by", "in", "of", "on", "the"];
const IN_BRACKETS: RegExp = /\([^)]*\)/g;
const BLANKS: RegExp = /\s+/;

function isTitleCase(label: string): boolean {
  return label
    .replace(IN_BRACKETS, " ")
    .split(BLANKS)
    .filter(Boolean)
    .every((word: string, index: number): boolean => {
      const first: string = word.charAt(0);
      return (
        (index > 0 && SMALL_WORDS.includes(word)) ||
        first === first.toUpperCase()
      );
    });
}

interface Recorded {
  unhandled: Array<Record<string, unknown>>;
  apiRequests: Array<{ method: string; url: string }>;
}

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const outsideRequests: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  const outside: Array<string> = [];
  pageErrors.set(page, errors);
  outsideRequests.set(page, outside);

  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });

  // Nothing may leave the fixture: no CDN, no telemetry, no real API.
  await page.route("**/*", async (route: Route) => {
    const url: URL = new URL(route.request().url());

    if (url.hostname === "127.0.0.1") {
      await route.continue();
      return;
    }

    outside.push(url.toString());
    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  // A page that threw while drawing is a bug even when the test passed.
  expect(pageErrors.get(page) || []).toEqual([]);
  expect(outsideRequests.get(page) || []).toEqual([]);

  if (!page.isClosed()) {
    const unhandled: Array<Record<string, unknown>> = await page.evaluate(
      (): Array<Record<string, unknown>> => {
        const fixture: Recorded | undefined = (
          window as unknown as { __resourceOverviewsFixture?: Recorded }
        ).__resourceOverviewsFixture;
        return fixture ? fixture.unhandled : [];
      },
    );

    // Every read the page made is one the fixture answers as the server does.
    expect(unhandled).toEqual([]);
  }
});

async function screenshot(page: Page, name: string): Promise<void> {
  await fsPromises.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

function withQuery(pagePath: string, query: string): string {
  return query ? `${pagePath}?${query}` : pagePath;
}

async function boxOf(locator: Locator): Promise<Box> {
  const box: Box | null = await locator.boundingBox();
  expect(box).not.toBeNull();
  return box!;
}

// The text of each line an element's words are laid out on, in order.
async function linesOf(locator: Locator): Promise<Array<string>> {
  return await locator.evaluate((element: Element): Array<string> => {
    const lines: Array<{ top: number; text: string }> = [];
    const walker: TreeWalker = document.createTreeWalker(
      element,
      NodeFilter.SHOW_TEXT,
    );
    let node: Node | null = walker.nextNode();

    while (node) {
      const text: string = node.textContent || "";

      for (let index: number = 0; index < text.length; index++) {
        const range: Range = document.createRange();
        range.setStart(node, index);
        range.setEnd(node, index + 1);
        const rect: DOMRect | undefined = range.getClientRects()[0];

        if (!rect || rect.width === 0) {
          continue;
        }

        const top: number = Math.round(rect.top);
        const last: { top: number; text: string } | undefined =
          lines[lines.length - 1];

        if (last && Math.abs(last.top - top) < 4) {
          last.text += text.charAt(index);
        } else {
          lines.push({ top, text: text.charAt(index) });
        }
      }

      node = walker.nextNode();
    }

    return lines.map((line: { top: number; text: string }): string => {
      return line.text.trim();
    });
  });
}

async function lineHeightOf(locator: Locator): Promise<number> {
  return await locator.evaluate((element: Element): number => {
    return parseFloat(getComputedStyle(element).lineHeight);
  });
}

async function openOverview(
  page: Page,
  pagePath: string,
  query: string = "",
): Promise<void> {
  await page.goto(withQuery(pagePath, query));
  await expect(page.getByTestId("resource-overview-header-row")).toBeVisible();
  await expect(
    page.getByTestId("resource-overview-details-body"),
  ).toBeVisible();
}

// The Details card's rows, as label: value.
async function detailRows(page: Page): Promise<Array<string>> {
  return await page
    .getByTestId("resource-overview-detail-row")
    .evaluateAll((rows: Array<Element>): Array<string> => {
      return rows.map((row: Element): string => {
        const term: string = row.querySelector("dt")?.textContent || "";
        const value: string = row.querySelector("dd")?.textContent || "";
        return `${term}: ${value}`;
      });
    });
}

function valueOfRow(page: Page, label: string): Locator {
  return page
    .getByTestId("resource-overview-detail-row")
    .filter({ has: page.locator("dt", { hasText: label }) })
    .getByTestId("resource-overview-detail-value");
}

// The labels the page's header lists beside its title, from 640px.
function headerLabels(page: Page): Locator {
  return page
    .locator("span.uppercase", { hasText: /^Labels$/ })
    .locator("xpath=..");
}

/*
 * ---------------------------------------------------------------------------
 * The Details card
 * ---------------------------------------------------------------------------
 */
test.describe("a service on OpenStack", () => {
  const CLOUD: string = "71000000-0000-4000-8000-000000000009";
  const INSTANCE: string = "2e1cfc3e-0001-4c2e-a4fc-c5cf0f2db585";

  test("says where it runs, down to the hypervisor, from the machine its telemetry names", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, SERVICE_PAGE, "openstack=instance");

    const card: Locator = page.getByTestId("service-openstack-placement");
    await expect(card).toContainText("Where this service runs");
    const instance: Locator = card.getByTestId("openstack-placement-instance");
    await expect(instance).toContainText("web-1");
    await expect(instance.getByRole("link")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/openstack/${CLOUD}/instances/${INSTANCE}`,
    );
    await expect(
      card.getByTestId("openstack-placement-hypervisor"),
    ).toContainText("compute-01.acme.example");
  });

  test("on several machines it is one card, with each on a line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, SERVICE_PAGE, "openstack=several");

    await expect(page.getByTestId("service-openstack-placement")).toHaveCount(
      1,
    );
    const rows: Locator = page.getByTestId("openstack-placement-row");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText("web-1");
    await expect(rows.nth(1)).toContainText("k8s-worker-1");
    await expect(rows.nth(1)).toContainText("compute-02.acme.example");
  });

  test("a service on no cloud says nothing of it at all", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, SERVICE_PAGE);

    await expect
      .poll(async (): Promise<boolean> => {
        const requests: Array<{ url: string }> = await page.evaluate(
          (): Array<{ url: string }> => {
            return (
              window as unknown as {
                __resourceOverviewsFixture: {
                  apiRequests: Array<{ url: string }>;
                };
              }
            ).__resourceOverviewsFixture.apiRequests;
          },
        );
        return requests.some((request: { url: string }): boolean => {
          return request.url.includes("/placement-of-service/");
        });
      })
      .toBe(true);
    await expect(page.getByTestId("service-openstack-placement")).toHaveCount(
      0,
    );
  });
});

test.describe("the Details card ends with the record's ID line", () => {
  test("a service: its reported facts, in order, no ID row, the ID line last and Edit in Settings", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, SERVICE_PAGE);

    expect(await detailRows(page)).toEqual([
      "Technology: NodeJS, TypeScript",
      "Runtime: nodejs 20.11.1",
      "Service Version: 2.7.0",
      "Deployment Environment: production",
      "Service Namespace: shop",
      "Cloud Provider: aws",
      "Cloud Platform: aws_ecs",
      "Cloud Region: eu-west-1",
      "Cloud Account ID: 123456789012",
    ]);
    await expect(page.getByText("Service ID", { exact: true })).toHaveCount(0);

    const body: Locator = page.getByTestId("resource-overview-details-body");
    const line: Locator = body.getByTestId("detail-id-line");
    await expect(line.getByTestId("detail-id-value")).toHaveText(SERVICE_ID);
    // Clipped to its first group, with the copy button beside it.
    const value: Box = await boxOf(line.getByTestId("detail-id-value"));
    expect(value.width).toBeLessThan(120);
    await expect(line.getByTestId("detail-id-copy")).toBeVisible();

    // Under every row.
    const [lastRow, lineBox] = (await boxesInOneFrame([
      page.getByTestId("resource-overview-detail-row").last(),
      line,
    ])) as [FrameBox, FrameBox];
    expect(lineBox.y).toBeGreaterThanOrEqual(lastRow.y + lastRow.height);

    await expect(
      page.getByTestId("edit-in-settings").getByRole("link"),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/service/${SERVICE_ID}/settings`,
    );
  });

  test("a new service: its one reported fact and its ID line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, SERVICE_PAGE, "resource=new");

    expect(await detailRows(page)).toEqual(["Technology: Node.js"]);
    await expect(
      page
        .getByTestId("resource-overview-details-body")
        .getByTestId("detail-id-value"),
    ).toHaveText(SERVICE_ID);
    // Nothing to say under the name, no labels to list.
    await expect(page.getByTestId("resource-hero-description")).toHaveCount(0);
    await expect(page.getByTestId("resource-overview-labels")).toHaveCount(0);
  });

  test("a database and a queue: their ID line, no ID row, and a link to their Settings page", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [pagePath, id, idRow, settings] of [
      [
        DATABASE_PAGE,
        DATABASE_ID,
        "Database ID",
        `/dashboard/${PROJECT_ID}/databases/${DATABASE_ID}/settings`,
      ],
      [
        QUEUE_PAGE,
        QUEUE_ID,
        "Queue ID",
        `/dashboard/${PROJECT_ID}/queues/${QUEUE_ID}/settings`,
      ],
    ] as Array<[string, string, string, string]>) {
      await openOverview(page, pagePath);

      await expect(
        page
          .getByTestId("resource-overview-details-body")
          .getByTestId("detail-id-value"),
      ).toHaveText(id);
      await expect(page.getByText(idRow, { exact: true })).toHaveCount(0);

      const link: Locator = page
        .getByTestId("edit-in-settings")
        .getByRole("link");
      await expect(link).toHaveAttribute("href", settings);
    }

    // The link goes where it says.
    await page.getByTestId("edit-in-settings").getByRole("link").click();
    await expect(page.getByTestId("stub-page")).toHaveText(
      `/dashboard/${PROJECT_ID}/queues/${QUEUE_ID}/settings`,
    );
  });

  test("a database's own words are set in words, its reported values in monospace", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, DATABASE_PAGE);

    const fontOf: (label: string) => Promise<string> = async (
      label: string,
    ): Promise<string> => {
      return await valueOfRow(page, label).evaluate(
        (element: Element): string => {
          return getComputedStyle(element).fontFamily;
        },
      );
    };

    await expect(valueOfRow(page, "Discovered From")).toHaveText(
      "Application traces",
    );
    expect(await fontOf("Discovered From")).not.toMatch(/mono/i);
    expect(await fontOf("Engine Metrics")).not.toMatch(/mono/i);
    expect(await fontOf("Version")).toMatch(/mono/i);
    expect(await fontOf("Endpoints")).toMatch(/mono/i);
  });

  test("in German: the rows' labels read in German", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, SERVICE_PAGE, "lang=de");

    const labels: Array<string> = (await detailRows(page)).map(
      (row: string): string => {
        return row.split(": ")[0]!;
      },
    );
    expect(labels).toEqual(
      [
        "Technology",
        "Runtime",
        "Service Version",
        "Deployment Environment",
        "Service Namespace",
        "Cloud Provider",
        "Cloud Platform",
        "Cloud Region",
        "Cloud Account ID",
      ].map((english: string): string => {
        return GERMAN[english] || english;
      }),
    );
    expect(labels).toContain(GERMAN["Cloud Account ID"]);
    expect(GERMAN["Cloud Account ID"]).not.toBe("Cloud Account ID");
  });
});

/*
 * #5307's follow-up: the Details rows read "Discovered from", "Engine
 * metrics" and "Recording health" beside "Service Version" and "Cloud
 * Provider"; a database's and a queue's card said its rows were "Metadata
 * captured from OpenTelemetry resource attributes."; and where a database
 * or a queue was found, and its engine metrics' status, read English on a
 * German or a Persian page - in the hero's chips and in the rows.
 */
test.describe("one casing, a line of its own and its words in the reader's language", () => {
  const PAGES: Record<string, string> = {
    service: SERVICE_PAGE,
    database: DATABASE_PAGE,
    queue: QUEUE_PAGE,
  };

  test("every Details label is Title Case, on a service's, a database's and a queue's card", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [name, labels] of DETAIL_LABELS) {
      await openOverview(page, PAGES[name]!);

      const drawn: Array<string> = (await detailRows(page)).map(
        (row: string): string => {
          return row.split(": ")[0]!;
        },
      );
      expect({ name, drawn }).toEqual({ name, drawn: labels });
      expect(
        drawn.filter((label: string): boolean => {
          return !isTitleCase(label);
        }),
      ).toEqual([]);
    }
  });

  test("each card's line says where its rows come from: a database's and a queue's are their own", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [name, line] of Object.entries(DETAILS_LINES)) {
      await openOverview(page, PAGES[name]!);

      await expect(page.getByText(line, { exact: true })).toBeVisible();
      for (const other of Object.values(DETAILS_LINES)) {
        if (other !== line) {
          await expect(page.getByText(other, { exact: true })).toHaveCount(0);
        }
      }
    }
  });

  test("in German, where a database was found and its engine metrics read in German, in its chips and its rows", async ({
    page,
  }: {
    page: Page;
  }) => {
    const found: string = GERMAN["Application traces"]!;
    const notConnected: string = GERMAN["Not connected"]!;
    expect(found).toBeTruthy();
    expect(found).not.toBe("Application traces");
    expect(notConnected).toBeTruthy();
    expect(notConnected).not.toBe("Not connected");

    await openOverview(page, DATABASE_PAGE, "lang=de");

    await expect(valueOfRow(page, GERMAN["Discovered From"]!)).toHaveText(
      found,
    );
    await expect(valueOfRow(page, GERMAN["Engine Metrics"]!)).toHaveText(
      notConnected,
    );
    // The hero's chips, under its top row, say the same in the same words.
    const hero: Locator = page
      .getByTestId("resource-overview-header-row")
      .locator("xpath=..");
    await expect(hero.getByText(found, { exact: true })).toBeVisible();
    await expect(hero).toContainText(notConnected);
    await expect(hero).not.toContainText("Application traces");
    await expect(hero).not.toContainText("Not connected");
    await expect(
      page.getByText(
        GERMAN[
          "Its engine and endpoints, where OneUptime found it, and its engine metrics."
        ]!,
        { exact: true },
      ),
    ).toBeVisible();
    await screenshot(page, "resource-overview-database-german");
  });

  test("in German, where a queue was found reads in German", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, QUEUE_PAGE, "lang=de");

    await expect(valueOfRow(page, GERMAN["Discovered From"]!)).toHaveText(
      GERMAN["Application traces"]!,
    );
  });

  test("in Persian, every Details label of the three cards reads in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [name, labels] of DETAIL_LABELS) {
      await openOverview(page, PAGES[name]!, "lang=fa");

      const drawn: Array<string> = (await detailRows(page)).map(
        (row: string): string => {
          return row.split(": ")[0]!;
        },
      );
      expect({ name, drawn }).toEqual({
        name,
        drawn: labels.map((english: string): string => {
          return PERSIAN[english]!;
        }),
      });
      // Persian lacked several of them: none is English now.
      for (const english of labels) {
        expect({ english, persian: PERSIAN[english] }).not.toEqual({
          english,
          persian: english,
        });
      }
    }
    await screenshot(page, "resource-overview-queue-persian");
  });
});

test.describe("the labels: the header's from 640px, a card of their own on a phone", () => {
  test("on a phone, a card under Details lists them; the header does not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(PHONE);
    await openOverview(page, SERVICE_PAGE);

    const card: Locator = page.getByTestId("resource-overview-labels");
    await expect(card).toBeVisible();
    for (const name of LABELS) {
      await expect(card).toContainText(name);
    }
    await expect(headerLabels(page)).toBeHidden();

    // Under the Details card, inside the page.
    const [cardBox, details] = (await boxesInOneFrame([
      card,
      page.getByTestId("resource-overview-details-body"),
    ])) as [FrameBox, FrameBox];
    expect(cardBox.y).toBeGreaterThan(details.y + details.height);
    expect(cardBox.x + cardBox.width).toBeLessThanOrEqual(PHONE.width);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "resource-overview-service-phone");
  });

  test("beside the side menu and at a laptop's width, the header lists them and there is no card", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [TABLET, LAPTOP]) {
      await page.setViewportSize(size);
      await openOverview(page, SERVICE_PAGE);

      await expect(headerLabels(page)).toBeVisible();
      for (const name of LABELS) {
        await expect(headerLabels(page)).toContainText(name);
      }
      await expect(page.getByTestId("resource-overview-labels")).toBeHidden();
    }

    await screenshot(page, "resource-overview-service-laptop");
  });
});

test.describe("a long value wraps inside its row, where it reads", () => {
  test("on a phone and beside the side menu: a name after its own dots, never past the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [PHONE, TABLET]) {
      await page.setViewportSize(size);
      await openOverview(page, SERVICE_PAGE, "resource=long");

      const namespace: Locator = valueOfRow(page, "Service Namespace");
      await expect(namespace).toHaveText(
        "com.acme-commerce.inventory.reservations",
      );
      const lines: Array<string> = await linesOf(namespace);
      for (const line of lines.slice(0, -1)) {
        expect({ line, endsAfterADot: line.endsWith(".") }).toEqual({
          line,
          endsAfterADot: true,
        });
      }

      // Every value inside its card.
      const values: Array<Locator> = await page
        .getByTestId("resource-overview-detail-value")
        .all();
      const [body, ...valueBoxes] = (await boxesInOneFrame([
        page.getByTestId("resource-overview-details-body"),
        ...values,
      ])) as [FrameBox, ...Array<FrameBox>];
      for (const value of valueBoxes) {
        expect(value.x + value.width).toBeLessThanOrEqual(
          body.x + body.width + 0.5,
        );
      }
      await expectNoSidewaysScroll(page);
    }

    await page.setViewportSize(PHONE);
    await screenshot(page, "resource-overview-service-long-phone");
  });
});

/*
 * ---------------------------------------------------------------------------
 * The hero
 * ---------------------------------------------------------------------------
 */
test.describe("the hero: the description under the name, the controls at the row's end", () => {
  test("the description is the hero's line at every width: two lines, and Show more exactly when there is more", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [PHONE, TABLET, LAPTOP]) {
      await page.setViewportSize(size);
      await openOverview(page, SERVICE_PAGE, "resource=long");

      const description: Locator = page.getByTestId(
        "resource-hero-description",
      );
      await expect(description).toBeVisible();
      await expect(description).toHaveText(LONG_DESCRIPTION);
      // Never in a hover title only: a phone and a keyboard never show one.
      await expect(description).not.toHaveAttribute("title");
      await expect(
        page.getByTestId("resource-overview-title-block"),
      ).toContainText("Reserves stock for every basket");

      const box: Box = await boxOf(description);
      expect(box.height).toBeLessThanOrEqual(
        2 * (await lineHeightOf(description)) + 1,
      );
      // Show more under it when its words run past two lines, and only then.
      const hidesWords: boolean = await description.evaluate(
        (element: Element): boolean => {
          return element.scrollHeight > element.clientHeight + 1;
        },
      );
      await expect(page.getByTestId(DESCRIPTION_TOGGLE)).toHaveCount(
        hidesWords ? 1 : 0,
      );
      // Not the Details card's line any more.
      await expect(
        page.getByTestId("resource-overview-details-body"),
      ).not.toContainText("Reserves stock");
      await expectNoSidewaysScroll(page);
    }
  });

  test("on a phone, Show more opens the whole description and Show less closes it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(PHONE);
    await openOverview(page, SERVICE_PAGE, "resource=long");

    const description: Locator = page.getByTestId("resource-hero-description");
    const toggle: Locator = page.getByTestId(DESCRIPTION_TOGGLE);
    const lineHeight: number = await lineHeightOf(description);

    await expect(toggle).toHaveText("Show more");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toHaveAttribute(
      "aria-controls",
      (await description.getAttribute("id")) || "",
    );
    // Under the words, its own words starting where theirs do.
    const [closed, toggleBox] = (await boxesInOneFrame([
      description,
      toggle,
    ])) as [FrameBox, FrameBox];
    expect(toggleBox.y).toBeGreaterThanOrEqual(closed.y + closed.height - 0.5);
    expect(Math.abs(toggleBox.x + 6 - closed.x)).toBeLessThanOrEqual(1);
    await screenshot(page, "resource-overview-service-description-phone");

    await toggle.click();
    await expect(toggle).toHaveText("Show less");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect((await boxOf(description)).height).toBeGreaterThan(
      2 * lineHeight + 1,
    );
    const lines: Array<string> = await linesOf(description);
    expect(lines[lines.length - 1]).toMatch(LONG_DESCRIPTION_END);
    expect(
      await description.evaluate((element: Element): boolean => {
        return element.scrollHeight <= element.clientHeight + 1;
      }),
    ).toBe(true);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "resource-overview-service-description-phone-open");

    // The keyboard closes it as a click does.
    await toggle.focus();
    await page.keyboard.press("Enter");
    await expect(toggle).toHaveText("Show more");
    expect((await boxOf(description)).height).toBeLessThanOrEqual(
      2 * lineHeight + 1,
    );
  });

  test("a short description has no Show more, at any width", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [TABLET, LAPTOP]) {
      await page.setViewportSize(size);
      await openOverview(page, SERVICE_PAGE);

      await expect(page.getByTestId("resource-hero-description")).toHaveText(
        DESCRIPTION,
      );
      await expect(page.getByTestId(DESCRIPTION_TOGGLE)).toHaveCount(0);
    }
  });

  test("a long name at a laptop's width keeps its room: whole, with the controls under it at the row's end", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(LAPTOP);
    await openOverview(page, SERVICE_PAGE, "resource=long");

    const name: Locator = page
      .getByTestId("resource-overview-title-block")
      .getByRole("heading", { level: 1 });
    await expect(name).toHaveText(LONG_SERVICE_NAME);
    // Not cut short beside the controls, as its own row did.
    expect(
      await name.evaluate((element: Element): boolean => {
        return element.scrollWidth > element.clientWidth + 0.5;
      }),
    ).toBe(false);

    const [row, title, select] = (await boxesInOneFrame([
      page.getByTestId("resource-overview-header-row"),
      page.getByTestId("resource-overview-title-block"),
      dropdownControlOf(
        page
          .getByTestId("resource-overview-controls")
          .getByRole("combobox", { name: "Auto-refresh" }),
      ),
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(select.y).toBeGreaterThanOrEqual(title.y + title.height);
    expect(row.x + row.width - (select.x + select.width)).toBeLessThanOrEqual(
      1,
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "resource-overview-service-long-name-laptop");
  });

  test("beside the side menu, the controls wrap under the title to the row's end; on a phone they start at its start", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [TABLET.width, 1024]) {
      await page.setViewportSize({ width, height: 900 });
      await openOverview(page, SERVICE_PAGE);

      const [row, title, select] = (await boxesInOneFrame([
        page.getByTestId("resource-overview-header-row"),
        page.getByTestId("resource-overview-title-block"),
        dropdownControlOf(
          page
            .getByTestId("resource-overview-controls")
            .getByRole("combobox", { name: "Auto-refresh" }),
        ),
      ])) as [FrameBox, FrameBox, FrameBox];

      // Under the title, ending where the row ends.
      expect(select.y).toBeGreaterThanOrEqual(title.y + title.height);
      expect(row.x + row.width - (select.x + select.width)).toBeLessThanOrEqual(
        1,
      );
    }

    await page.setViewportSize(TABLET);
    await screenshot(page, "resource-overview-service-768");

    await page.setViewportSize(PHONE);
    await openOverview(page, SERVICE_PAGE);
    const [row, picker] = (await boxesInOneFrame([
      page.getByTestId("resource-overview-header-row"),
      page
        .getByTestId("resource-overview-controls")
        .getByRole("button")
        .first(),
    ])) as [FrameBox, FrameBox];
    expect(Math.abs(picker.x - row.x)).toBeLessThanOrEqual(1);
  });

  test("at a laptop's width the controls sit beside the title, as before", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(LAPTOP);
    await openOverview(page, SERVICE_PAGE);

    const [title, controls] = (await boxesInOneFrame([
      page.getByRole("heading", { level: 1 }).last(),
      page.getByTestId("resource-overview-controls"),
    ])) as [FrameBox, FrameBox];
    expect(controls.x).toBeGreaterThan(title.x + title.width);
    expect(controls.y).toBeLessThan(title.y + title.height);
    await expect(page.getByTestId("resource-hero-description")).toHaveText(
      DESCRIPTION,
    );
  });

  test("right to left, beside the side menu: the controls at the row's other end", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(TABLET);
    await openOverview(page, DATABASE_PAGE, "dir=rtl");

    const [row, select] = (await boxesInOneFrame([
      page.getByTestId("resource-overview-header-row"),
      dropdownControlOf(
        page
          .getByTestId("resource-overview-controls")
          .getByRole("combobox", { name: "Auto-refresh" }),
      ),
    ])) as [FrameBox, FrameBox];
    expect(Math.abs(select.x - row.x)).toBeLessThanOrEqual(1);

    const description: Locator = page.getByTestId("resource-hero-description");
    expect(
      await description.evaluate((element: Element): string => {
        return getComputedStyle(element).textAlign;
      }),
    ).toBe("right");
    await expectNoSidewaysScroll(page);
    await screenshot(page, "resource-overview-database-rtl-768");
  });
});

/*
 * ---------------------------------------------------------------------------
 * The services tables: a queue's Producers and Consumers, a database's
 * Calling services (?callers=)
 * ---------------------------------------------------------------------------
 */

/*
 * "A message queue's Consumers table header 'P95 PROCESSING' runs past its
 * card when the two cards share a row at 1280." Each table is measured in
 * the card that holds it: every column name and figure inside the card's
 * frame, no figure cut, no word broken inside itself - only a service's
 * name may be cut short, and then it says itself whole under the pointer.
 */
const QUEUE_TABLES: Array<string> = [
  "message-queue-producers",
  "message-queue-consumers",
];
const DATABASE_TABLE: string = "database-calling-services";

// A laptop's two widths, beside the side menu at 1024 and 768, and a phone.
const WIDTHS: Array<{ width: number; height: number }> = [
  LAPTOP,
  { width: 1440, height: 900 },
  { width: 1024, height: 900 },
  TABLET,
  PHONE,
];

interface TableFit {
  // Boxes past the card's frame, by what they say.
  outside: Array<string>;
  // Boxes whose words run past their own box (a name cut short is fine).
  overflowing: Array<string>;
  // Words a line ended inside of, with the line they ended.
  brokenWords: Array<string>;
  // Names cut short that do not say themselves whole under the pointer.
  cutWithoutTitle: Array<string>;
}

async function tableFit(page: Page, testId: string): Promise<TableFit> {
  return await page.getByTestId(testId).evaluate((table: Element): TableFit => {
    const card: Element | null = table.closest("[data-testid=card]");
    const frame: DOMRect = (
      card?.firstElementChild || table
    ).getBoundingClientRect();
    const fit: TableFit = {
      outside: [],
      overflowing: [],
      brokenWords: [],
      cutWithoutTitle: [],
    };
    const cells: Array<HTMLElement> = Array.from(
      table.querySelectorAll(
        "[role=columnheader], [role=rowheader], [role=cell]",
      ),
    ) as Array<HTMLElement>;

    for (const cell of cells) {
      const text: string = (cell.textContent || "").trim();
      const role: string = cell.getAttribute("role") || "";
      const box: DOMRect = cell.getBoundingClientRect();

      // A screen reader's column name on a phone has no box to place.
      if (box.width <= 1) {
        continue;
      }

      if (box.left < frame.left - 0.5 || box.right > frame.right + 0.5) {
        fit.outside.push(text);
      }

      const isCut: boolean = cell.scrollWidth > cell.clientWidth + 1;

      if (role === "rowheader") {
        if (isCut && cell.getAttribute("title") !== text) {
          fit.cutWithoutTitle.push(text);
        }
      } else if (isCut) {
        fit.overflowing.push(text);
      }

      // Each line but the last ends at a space or after a hyphen.
      const node: Node | null = cell.firstChild;
      if (role !== "columnheader" || !node) {
        continue;
      }
      const tops: Array<number> = [];
      const ends: Array<number> = [];
      for (let index: number = 0; index < text.length; index++) {
        const range: Range = document.createRange();
        range.setStart(node, index);
        range.setEnd(node, index + 1);
        const rect: DOMRect | undefined = range.getClientRects()[0];
        if (!rect || rect.width === 0) {
          continue;
        }
        const top: number = Math.round(rect.top);
        if (tops.length === 0 || Math.abs(tops[tops.length - 1]! - top) > 3) {
          if (tops.length > 0) {
            ends.push(index - 1);
          }
          tops.push(top);
        }
      }
      for (const end of ends) {
        const last: string = text.charAt(end);
        const next: string = text.charAt(end + 1);
        if (last !== "-" && last !== " " && next !== " ") {
          fit.brokenWords.push(text);
        }
      }
    }

    return fit;
  });
}

// Each column's left and right edge, in the header and in every row.
async function columnEdges(
  page: Page,
  testId: string,
): Promise<Array<Array<[number, number]>>> {
  return await page
    .getByTestId(testId)
    .evaluate((table: Element): Array<Array<[number, number]>> => {
      return Array.from(table.querySelectorAll("[role=row]")).map(
        (row: Element): Array<[number, number]> => {
          return Array.from(
            row.querySelectorAll("[role=columnheader], [role=cell]"),
          )
            .filter((cell: Element): boolean => {
              return cell.getBoundingClientRect().width > 1;
            })
            .slice(-3)
            .map((cell: Element): [number, number] => {
              const box: DOMRect = cell.getBoundingClientRect();
              return [Math.round(box.left), Math.round(box.right)];
            });
        },
      );
    });
}

test.describe("the services tables fit their cards", () => {
  test("a queue's two tables, at every width, in English and German: every column name and figure inside its card, no figure cut, no word broken inside itself", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Every width in English; German's longer words where they bite.
    for (const [query, widths] of [
      ["callers=busy", WIDTHS],
      ["callers=busy&lang=de", [LAPTOP, TABLET, PHONE]],
      ["callers=long", [LAPTOP]],
      ["callers=long&lang=de", [LAPTOP, PHONE]],
    ] as Array<[string, Array<{ width: number; height: number }>]>) {
      for (const size of widths) {
        await page.setViewportSize({ width: size.width, height: size.height });
        await openOverview(page, QUEUE_PAGE, query);

        for (const testId of QUEUE_TABLES) {
          await expect(page.getByTestId(testId)).toBeVisible();
          expect({
            query,
            width: size.width,
            testId,
            ...(await tableFit(page, testId)),
          }).toEqual({
            query,
            width: size.width,
            testId,
            outside: [],
            overflowing: [],
            brokenWords: [],
            cutWithoutTitle: [],
          });
        }
        await expectNoSidewaysScroll(page);
      }
    }
  });

  test("two cards in a row at 1280: the column names fit beside the services' names, and every figure lines up under its name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(LAPTOP);
    await openOverview(page, QUEUE_PAGE, "callers=busy");

    // The two cards share the row.
    const [producers, consumers] = (await boxesInOneFrame([
      page.getByTestId("message-queue-producers"),
      page.getByTestId("message-queue-consumers"),
    ])) as [FrameBox, FrameBox];
    expect(Math.abs(producers.y - consumers.y)).toBeLessThanOrEqual(1);
    expect(consumers.x).toBeGreaterThan(producers.x + producers.width);

    for (const testId of QUEUE_TABLES) {
      const edges: Array<Array<[number, number]>> = await columnEdges(
        page,
        testId,
      );
      const [header, ...rows] = edges;
      expect(header).toHaveLength(3);
      expect(rows.length).toBeGreaterThan(0);
      for (const row of rows) {
        expect(row).toEqual(header);
      }
    }

    // The service names are whole: the column names give way instead.
    const consumersTable: Locator = page.getByTestId("message-queue-consumers");
    for (const name of [
      "analytics-ingest",
      "fulfillment-worker",
      "invoice-renderer",
    ]) {
      const cell: Locator = consumersTable
        .getByRole("rowheader")
        .filter({ hasText: name });
      expect(
        await cell.evaluate((element: Element): boolean => {
          return element.scrollWidth <= element.clientWidth + 1;
        }),
      ).toBe(true);
    }
    await expect(
      consumersTable.getByTestId("message-queue-consumers-footer"),
    ).toHaveText("Showing the 10 busiest of 12 consuming services.");
    await screenshot(page, "resource-overview-queue-services-1280");
  });

  test("on a phone each service is two lines: its name across the table, then its figures under the column names", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(PHONE);
    await openOverview(page, QUEUE_PAGE, "callers=busy");

    const table: Locator = page.getByTestId("message-queue-consumers");
    const row: Locator = table
      .getByTestId("message-queue-consumers-row")
      .first();
    const [name, tableBox] = (await boxesInOneFrame([
      row.getByRole("rowheader"),
      table,
    ])) as [FrameBox, FrameBox];

    // Its name has the table's width, less its padding.
    expect(name.width).toBeGreaterThan(tableBox.width - 40);
    for (const cell of await row.getByRole("cell").all()) {
      const figure: Box = await boxOf(cell);
      expect(figure.y).toBeGreaterThanOrEqual(name.y + name.height - 1);
    }

    // The figures under the column names; the names' column is a screen reader's.
    const [header, ...rows] = await columnEdges(
      page,
      "message-queue-consumers",
    );
    for (const edges of rows) {
      expect(edges).toEqual(header);
    }
    await expect(
      table.getByRole("columnheader", { name: "Service" }),
    ).toHaveClass(/sr-only/);
    await screenshot(page, "resource-overview-queue-services-phone");
  });

  test("a long service name is cut short to its column and says itself whole under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      await page.setViewportSize(size);
      await openOverview(page, QUEUE_PAGE, "callers=long");

      const cell: Locator = page
        .getByTestId("message-queue-consumers")
        .getByRole("rowheader")
        .first();
      await expect(cell).toHaveAttribute(
        "title",
        "order-fulfillment-orchestrator-eu-west-2-canary-green",
      );
      expect(
        await cell.evaluate((element: Element): string => {
          return getComputedStyle(element).textOverflow;
        }),
      ).toBe("ellipsis");
    }
  });

  test("a database's calling services, a card of its own: one line per service at a laptop's width, two on a phone, inside the card in German too", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [query, widths] of [
      ["callers=busy", [LAPTOP, { width: 1024, height: 900 }, PHONE]],
      ["callers=long&lang=de", [LAPTOP, TABLET, PHONE]],
    ] as Array<[string, Array<{ width: number; height: number }>]>) {
      for (const size of widths) {
        await page.setViewportSize({ width: size.width, height: size.height });
        await openOverview(page, DATABASE_PAGE, query);
        await expect(page.getByTestId(DATABASE_TABLE)).toBeVisible();

        expect({
          query,
          width: size.width,
          ...(await tableFit(page, DATABASE_TABLE)),
        }).toEqual({
          query,
          width: size.width,
          outside: [],
          overflowing: [],
          brokenWords: [],
          cutWithoutTitle: [],
        });
      }
    }

    await page.setViewportSize(LAPTOP);
    await openOverview(page, DATABASE_PAGE, "callers=busy");
    const row: Locator = page
      .getByTestId("database-calling-service-row")
      .first();
    const cells: Array<Locator> = await row.getByRole("cell").all();
    const [name, ...figures] = (await boxesInOneFrame([
      row.getByRole("rowheader"),
      ...cells,
    ])) as [FrameBox, ...Array<FrameBox>];
    for (const figure of figures) {
      // On the name's line.
      expect(Math.abs(figure.y - name.y)).toBeLessThanOrEqual(2);
    }
    // No figure's column narrower than 6rem, so the figures do not huddle.
    const tracks: Array<number> = await page
      .getByTestId(DATABASE_TABLE)
      .getByRole("table")
      .evaluate((grid: Element): Array<number> => {
        return getComputedStyle(grid)
          .gridTemplateColumns.split(" ")
          .map((track: string): number => {
            return parseFloat(track);
          });
      });
    expect(tracks).toHaveLength(4);
    for (const track of tracks.slice(1)) {
      expect(track).toBeGreaterThanOrEqual(96 - 0.5);
    }
    // The name takes the rest of a wide table.
    expect(tracks[0]!).toBeGreaterThan(tracks[1]! * 2);
    await screenshot(page, "resource-overview-database-callers-1280");
  });

  test("dark: the column names' band and the rows' lines read on a dark card", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      await page.setViewportSize(size);
      await openOverview(page, QUEUE_PAGE, "callers=busy&theme=dark");

      const header: Locator = page
        .getByTestId("message-queue-consumers")
        .getByRole("row")
        .first();
      const colors: { band: string; words: string } = await header.evaluate(
        (element: Element): { band: string; words: string } => {
          return {
            band: getComputedStyle(element).backgroundColor,
            words: getComputedStyle(element).color,
          };
        },
      );
      // Not the light theme's grey-50 band, and words that differ from it.
      expect(colors.band).not.toBe("rgb(249, 250, 251)");
      expect(colors.words).not.toBe(colors.band);
      expect({
        width: size.width,
        ...(await tableFit(page, "message-queue-consumers")),
      }).toEqual({
        width: size.width,
        outside: [],
        overflowing: [],
        brokenWords: [],
        cutWithoutTitle: [],
      });
    }
    await screenshot(page, "resource-overview-queue-services-phone-dark");
  });

  test("Korean, Japanese and Chinese column names break between their words, never inside one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(LAPTOP);
    await openOverview(page, QUEUE_PAGE, "callers=busy");

    /*
     * Each language's words for the duration's column - its locale's, and
     * Japanese's longest katakana word, which the locale had before - in
     * the column a card beside another gives it: a browser breaks Korean,
     * Japanese and Chinese between any two characters unless the column
     * keeps words whole ("p95 처리 시" / "간", "パブリッ" / "シュ時間").
     */
    for (const [code, words] of [
      ["ko", "p95 처리 시간"],
      ["ko", "p95 게시 시간"],
      ["ja", "p95 パブリッシュ時間"],
      ["zh-CN", "p95 发布时间"],
    ] as Array<[string, string]>) {
      for (const testId of QUEUE_TABLES) {
        await page
          .getByTestId(testId)
          .getByRole("columnheader")
          .last()
          .evaluate(
            (header: Element, [lang, text]: [string, string]): void => {
              header.textContent = text;
              header.setAttribute("lang", lang);
            },
            [code, words] as [string, string],
          );
        const fit: TableFit = await tableFit(page, testId);
        expect({
          code,
          words,
          testId,
          brokenWords: fit.brokenWords,
          outside: fit.outside,
        }).toEqual({
          code,
          words,
          testId,
          brokenWords: [],
          outside: [],
        });
      }
    }
  });

  // Persian's own unit for milliseconds, as its locale writes "{{value}} ms".
  const PERSIAN_MILLISECONDS: string = dashboardWord(
    "fa",
    "{{value}} ms",
  ).replace("{{value}} ", "");

  test("Persian, right to left: every figure reads the way it is written - a duration's unit after its number, at the end of its column", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      await page.setViewportSize(size);
      await openOverview(page, QUEUE_PAGE, "callers=busy&lang=fa&dir=rtl");

      const figures: Array<{
        text: string;
        numberFirst: boolean;
        atEnd: boolean;
      }> = await page
        .getByTestId("message-queue-consumers")
        .getByRole("cell")
        .evaluateAll(
          (
            cells: Array<Element>,
          ): Array<{ text: string; numberFirst: boolean; atEnd: boolean }> => {
            return cells
              .map(
                (
                  cell: Element,
                ): { text: string; numberFirst: boolean; atEnd: boolean } => {
                  const text: string = cell.textContent || "";
                  // The figure's own text, however the cell holds it.
                  const node: Node | null = document
                    .createTreeWalker(cell, NodeFilter.SHOW_TEXT)
                    .nextNode();
                  const range: Range = document.createRange();
                  if (text.length < 2) {
                    return { text, numberFirst: true, atEnd: true };
                  }
                  if (!node || node.textContent !== text) {
                    return { text, numberFirst: false, atEnd: false };
                  }
                  range.setStart(node, 0);
                  range.setEnd(node, 1);
                  const first: DOMRect = range.getBoundingClientRect();
                  range.setStart(node, text.length - 1);
                  range.setEnd(node, text.length);
                  const last: DOMRect = range.getBoundingClientRect();
                  const cellBox: DOMRect = cell.getBoundingClientRect();
                  /*
                   * The way the figure itself is written: "7.5 ms" left to
                   * right, "۷٫۵ میلی‌ثانیه" right to left (#8748).
                   */
                  const isRightToLeft: boolean =
                    getComputedStyle(node.parentElement || cell).direction ===
                    "rtl";
                  return {
                    text,
                    /*
                     * Its first character, a digit, is drawn where the
                     * figure starts: left of its last in "7.5 ms", right of
                     * it in "۷٫۵ میلی‌ثانیه".
                     */
                    numberFirst: isRightToLeft
                      ? first.right > last.right
                      : first.left < last.left,
                    // Right to left, a column's end is its left edge.
                    atEnd:
                      Math.abs(
                        Math.min(first.left, last.left) - cellBox.left,
                      ) <= 1,
                  };
                },
              )
              .filter(
                (figure: {
                  text: string;
                  numberFirst: boolean;
                  atEnd: boolean;
                }): boolean => {
                  return figure.text.length > 1;
                },
              );
          },
        );

      expect(figures.length).toBeGreaterThan(20);
      for (const figure of figures) {
        expect({ width: size.width, ...figure }).toEqual({
          width: size.width,
          text: figure.text,
          numberFirst: true,
          atEnd: true,
        });
      }
      /*
       * What a person reads: the duration in Persian, its unit after its
       * number and held to it (#8348, #8302), never "ms 7.5".
       */
      expect(
        figures.map((figure: { text: string }): string => {
          return figure.text;
        }),
      ).toContain(withUnit("۷٫۵", PERSIAN_MILLISECONDS));
    }
    await screenshot(page, "resource-overview-queue-services-phone-rtl");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Dark, and what the pages read
 * ---------------------------------------------------------------------------
 */
test.describe("dark, and what the pages read", () => {
  test("dark, on a phone and at a laptop's width: the Details card, its ID line and the labels card stay inside the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [PHONE, LAPTOP]) {
      await page.setViewportSize(size);
      await openOverview(page, QUEUE_PAGE, "theme=dark");

      const line: Locator = page
        .getByTestId("resource-overview-details-body")
        .getByTestId("detail-id-line");
      await expect(line).toBeVisible();
      const colors: { text: string; card: string } = await line.evaluate(
        (element: Element): { text: string; card: string } => {
          let ancestor: Element | null = element.parentElement;
          let card: string = "";
          while (ancestor && !card) {
            const background: string =
              getComputedStyle(ancestor).backgroundColor;
            if (background && background !== "rgba(0, 0, 0, 0)") {
              card = background;
            }
            ancestor = ancestor.parentElement;
          }
          return { text: getComputedStyle(element).color, card };
        },
      );
      expect(colors.text).not.toBe(colors.card);
      await expectNoSidewaysScroll(page);
    }

    await page.setViewportSize(PHONE);
    await screenshot(page, "resource-overview-queue-phone-dark");
  });

  test("each Overview reads its record, and nothing the fixture does not model", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const pagePath of [
      SERVICE_PAGE,
      DATABASE_PAGE,
      QUEUE_PAGE,
      FUNCTION_PAGE,
    ]) {
      await openOverview(page, pagePath);
      const recorded: {
        itemRequests: Array<{ modelName: string }>;
      } = await page.evaluate(
        (): { itemRequests: Array<{ modelName: string }> } => {
          return (
            window as unknown as {
              __resourceOverviewsFixture: {
                itemRequests: Array<{ modelName: string }>;
              };
            }
          ).__resourceOverviewsFixture;
        },
      );
      expect(recorded.itemRequests.length).toBeGreaterThan(0);
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * The Security card: what Security Events read from a record's own logs
 * ---------------------------------------------------------------------------
 *
 * A service and a serverless function have no name or address an event
 * would name them by: Security Events tells about them by the events read
 * from their own logs, so their card counts those events and findings,
 * opens their own Security Events page, and has no open cases or risk to
 * show (Components/SecurityConnections, ?security=). The service's card was
 * drawn here first; the serverless function's is the same card on its own
 * Overview (Pages/Serverless/View/Overview.tsx), and is drawn and measured
 * the same way.
 */
const SECURITY_NEWS: string =
  "What Security Events found in its logs in the last 7 days.";
const SECURITY_QUIET: string =
  "No security event was read from its logs in the last 7 days.";

interface LogSource {
  // How a test names it.
  noun: string;
  // Its screenshots' name.
  slug: string;
  // What the page asks Security Events about.
  kind: "Service" | "ServerlessFunction";
  id: string;
  page: string;
}

const LOG_SOURCES: Array<LogSource> = [
  {
    noun: "service",
    slug: "service",
    kind: "Service",
    id: SERVICE_ID,
    page: SERVICE_PAGE,
  },
  {
    noun: "serverless function",
    slug: "serverless-function",
    kind: "ServerlessFunction",
    id: FUNCTION_ID,
    page: FUNCTION_PAGE,
  },
];

interface SecurityRead {
  method: string;
  url: string;
  body: { kind?: string; id?: string };
}

function securityCard(page: Page): Locator {
  return page.getByTestId("resource-security-card");
}

// What the page asked Security Events about.
async function securityReads(page: Page): Promise<Array<SecurityRead>> {
  const requests: Array<SecurityRead> = await page.evaluate(
    (): Array<SecurityRead> => {
      return JSON.parse(
        JSON.stringify(
          (
            window as unknown as {
              __resourceOverviewsFixture: {
                apiRequests: Array<SecurityRead>;
              };
            }
          ).__resourceOverviewsFixture.apiRequests,
        ),
      );
    },
  );

  // The fixture records each request's path.
  return requests.filter((request: SecurityRead): boolean => {
    return new URL(request.url, "http://127.0.0.1").pathname.endsWith(
      "/security-case/resource-security",
    );
  });
}

// The card's parts that reach past its own edges: none, where it reads whole.
async function partsOutside(card: Locator): Promise<Array<string>> {
  return await card.evaluate((root: Element): Array<string> => {
    const box: DOMRect = root.getBoundingClientRect();
    const found: Array<string> = [];
    root.querySelectorAll("*").forEach((element: Element): void => {
      const part: DOMRect = element.getBoundingClientRect();
      if (
        part.width > 0 &&
        part.height > 0 &&
        (part.left < box.left - 1 || part.right > box.right + 1)
      ) {
        found.push((element.textContent || "").trim().slice(0, 40));
      }
    });
    return found;
  });
}

for (const source of LOG_SOURCES) {
  test.describe(`the Security card: what Security Events read from the ${source.noun}'s own logs`, () => {
    test(`a project that uses no Security Events is told nothing: the ${source.noun} is asked about, and no card is drawn`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openOverview(page, source.page);
      await expect
        .poll(
          async (): Promise<number> => {
            return (await securityReads(page)).length;
          },
          { timeout: 30000 },
        )
        .toBeGreaterThan(0);

      // It asks about this record, by its kind and its own id - and only it.
      const asked: Array<{ kind: string; id: string }> = (
        await securityReads(page)
      ).map((read: SecurityRead): { kind: string; id: string } => {
        return { kind: read.body.kind || "", id: read.body.id || "" };
      });
      expect(asked).toEqual([{ kind: source.kind, id: source.id }]);
      await expect(securityCard(page)).toHaveCount(0);
    });

    test("its week of events and findings, each opening Security Events on its own logs - and no cases or risk, which need a name", async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize(LAPTOP);
      await openOverview(page, source.page, "security=news");
      const card: Locator = securityCard(page);
      await expect(card).toBeVisible({ timeout: 30000 });
      await expect(card).toHaveAttribute("data-state", "news");
      await expect(card).toContainText(SECURITY_NEWS);

      /*
       * Its own Security Events page, beside its Logs (#9628, #9780), over
       * the card's week: the page reads its logs itself, so no search.
       */
      const events: Locator = card.getByTestId("resource-security-open");
      await expect(events).toHaveText("312");
      const week: URL = new URL(
        (await events.getAttribute("href"))!,
        "http://127.0.0.1",
      );
      expect(week.pathname).toBe(`${source.page}/security-events`);
      expect(week.searchParams.get("range")).toBe("Custom");
      expect(
        new Date(week.searchParams.get("end")!).getTime() -
          new Date(week.searchParams.get("start")!).getTime(),
      ).toBe(7 * 24 * 60 * 60 * 1000);
      expect(week.searchParams.get("search")).toBeNull();
      await expect(card).toContainText("Last seen 40 minutes ago");
      await expect(card).toContainText("Critical");

      // Two figures: the events and the findings. No case or risk names it.
      const figures: Locator = card.getByRole("group", { name: "Security" });
      await expect(figures).toContainText("Events");
      await expect(figures).toContainText("Findings");
      await expect(figures).not.toContainText("Open Cases");
      await expect(figures).not.toContainText("Risk");
      await expect(card.getByTestId("resource-security-cases")).toHaveCount(0);

      // Open in Security Events opens its own page too: no entity there names it.
      expect(
        await card
          .getByRole("link", { name: "Open in Security Events" })
          .getAttribute("href"),
      ).toBe(await events.getAttribute("href"));
    });

    test("a week with nothing read from its logs says so in one line", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openOverview(page, source.page, "security=quiet");
      const card: Locator = securityCard(page);
      await expect(card).toBeVisible({ timeout: 30000 });
      await expect(card).toHaveAttribute("data-state", "quiet");
      await expect(card).toContainText(SECURITY_QUIET);
      await expect(card.getByRole("group", { name: "Security" })).toHaveCount(
        0,
      );
    });

    test("Refresh reads it again, and the card stays", async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize(LAPTOP);
      await openOverview(page, source.page, "security=news");
      const card: Locator = securityCard(page);
      await expect(card).toBeVisible({ timeout: 30000 });
      expect(await securityReads(page)).toHaveLength(1);

      await page
        .getByTestId("resource-overview-controls")
        .getByRole("button", { name: "Refresh" })
        .click();
      await expect
        .poll(
          async (): Promise<number> => {
            return (await securityReads(page)).length;
          },
          { timeout: 30000 },
        )
        .toBe(2);
      await expect(card).toHaveAttribute("data-state", "news");
      await expect(card.getByTestId("resource-security-open")).toHaveText(
        "312",
      );
    });

    for (const [name, size, theme] of [
      ["phone", PHONE, undefined],
      ["phone, dark", PHONE, "dark"],
      ["tablet", TABLET, undefined],
      ["laptop", LAPTOP, undefined],
      ["laptop, dark", LAPTOP, "dark"],
    ] as Array<
      [string, { width: number; height: number }, "dark" | undefined]
    >) {
      test(`on a ${name} page the card reads whole, its two figures side by side, and nothing scrolls sideways`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize(size);
        await openOverview(
          page,
          source.page,
          `security=news${theme ? `&theme=${theme}` : ""}`,
        );
        const card: Locator = securityCard(page);
        await expect(card.getByTestId("resource-security-open")).toBeVisible({
          timeout: 30000,
        });

        await expectNoSidewaysScroll(page);
        expect(await partsOutside(card)).toEqual([]);

        // Two short figures share a row from 16rem of the card's own width: on every page here.
        const tops: Array<number> = await card
          .getByRole("group", { name: "Security" })
          .evaluate((bar: Element): Array<number> => {
            return Array.from(bar.children).map((cell: Element): number => {
              return Math.round(cell.getBoundingClientRect().top);
            });
          });
        expect(tops).toHaveLength(2);
        expect(new Set(tops).size).toBe(1);

        await fsPromises.mkdir(SCREENSHOTS, { recursive: true });
        await card.scrollIntoViewIfNeeded();
        await page.mouse.move(0, 0);
        await card.screenshot({
          path: path.join(
            SCREENSHOTS,
            `${source.slug}-security-card-${name.replace(", ", "-")}-synthetic.png`,
          ),
          animations: "disabled",
        });
      });
    }
  });
}

/*
 * The serverless function's card in the reader's language: its sentence and
 * its link in German, and in Persian right to left, where the link keeps to
 * the header's end - the left - and the card still reads whole on a phone.
 */
test.describe("the serverless function's Security card in German and in Persian", () => {
  for (const [language, words, query, isRightToLeft] of [
    ["German", GERMAN, "lang=de", false],
    ["Persian, right to left", PERSIAN, "lang=fa&dir=rtl", true],
  ] as Array<[string, Record<string, string>, string, boolean]>) {
    test(`${language}: the card's words in the reader's language, whole on a phone and at a laptop's width`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const sentence: string | undefined = words[SECURITY_NEWS];
      const link: string | undefined = words["Open in Security Events"];
      // Translated, not the English left in place.
      expect(sentence).toBeTruthy();
      expect(sentence).not.toBe(SECURITY_NEWS);
      expect(link).toBeTruthy();
      expect(link).not.toBe("Open in Security Events");

      for (const size of [PHONE, LAPTOP]) {
        await page.setViewportSize(size);
        await openOverview(page, FUNCTION_PAGE, `security=news&${query}`);
        const card: Locator = securityCard(page);
        await expect(card).toBeVisible({ timeout: 30000 });
        await expect(card).toContainText(sentence!);
        await expect(card.getByRole("link", { name: link! })).toBeVisible();

        await expectNoSidewaysScroll(page);
        expect(await partsOutside(card)).toEqual([]);

        if (isRightToLeft) {
          // Right to left, the header's link sits at its end: the card's left.
          const [cardBox, linkBox] = (await boxesInOneFrame([
            card,
            card.getByTestId("resource-security-open-in-security-events"),
          ])) as [FrameBox, FrameBox];
          expect(linkBox.x - cardBox.x).toBeLessThan(
            cardBox.x + cardBox.width - (linkBox.x + linkBox.width),
          );
        }
      }
    });
  }
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German and Persian whole, parsed on every page load of every test. English
 * is in the bundle now, and each other language a chunk of its own, loaded
 * only by a page drawn in it (SuiteHelpers/FixtureLocales.js), built as the
 * Dashboard ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "fa"],
  address: (language: string): string => {
    return language === "en"
      ? SERVICE_PAGE
      : `${SERVICE_PAGE}?lang=${language}`;
  },
});
