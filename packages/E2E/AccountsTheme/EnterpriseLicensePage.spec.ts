import {
  APIResponse,
  BrowserContext,
  Download,
  expect,
  Page,
  Route,
  test,
} from "@playwright/test";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * AN ENTERPRISE LICENSE'S PAGE (#13779), as a customer opens it from the
 * link in their email: /accounts/enterprise-license/<token>, on OneUptime
 * Cloud (the fixture's env.js says billing is on for these tests only).
 *
 * The link's token leaves the address bar before the page's code runs and
 * travels in the body of each request, never in an address; nothing
 * measures the page. The page draws the license, its key (masked until
 * asked for, then shown, copied or downloaded), the steps to apply it, an
 * offline license token for an installation with no internet, and the
 * installations that use it - light and dark, on a laptop and a phone, and
 * right to left in Persian. Without a working link it asks for an email
 * address, and says to check the inbox whatever the address.
 *
 * Screenshots go to output/playwright/accounts-theme-ui.
 */

const TOKEN: string = "9f".repeat(32);
const LICENSE_KEY: string = "ou-ent-7Kq2-Vn8x-Rt4m-Hc9w-Zp3s-Lb6d";
const INSTANCE_ID: string = "3f2b6c1e-8d4a-4b7e-9c0f-1a2b3c4d5e6f";

const SCREENSHOTS: string = "../../output/playwright/accounts-theme-ui";

const LAPTOP: { width: number; height: number } = { width: 1280, height: 900 };
const PHONE: { width: number; height: number } = { width: 390, height: 844 };

interface LicensePageRecord {
  requests: Array<string>;
  addresses: Array<string>;
  licensePageBodies: Array<{ route: string; body: Record<string, unknown> }>;
  unexpected: Array<string>;
}

const recordOf: (page: Page) => Promise<LicensePageRecord> = async (
  page: Page,
): Promise<LicensePageRecord> => {
  return page.evaluate((): LicensePageRecord => {
    return (window as unknown as { __accountsThemeFixture: LicensePageRecord })
      .__accountsThemeFixture;
  });
};

// OneUptime Cloud: the page exists only where licenses are issued.
const onCloud: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  await page.route("**/accounts/env.js", async (route: Route) => {
    const response: APIResponse = await route.fetch();
    const script: string = await response.text();

    expect(script).toContain('"BILLING_ENABLED":"false"');

    await route.fulfill({
      response: response,
      body: script.replace(
        '"BILLING_ENABLED":"false"',
        '"BILLING_ENABLED":"true"',
      ),
    });
  });
};

// What the person picked on the page's theme switcher, kept by the browser.
type Theme = "light" | "dark";

const keep: (
  context: BrowserContext,
  data: { theme: Theme; language?: string },
) => Promise<void> = async (
  context: BrowserContext,
  data: { theme: Theme; language?: string },
): Promise<void> => {
  await context.addInitScript(
    (kept: { theme: string; language: string }): void => {
      window.localStorage.setItem("oneuptime-dashboard-theme", kept.theme);
      window.localStorage.setItem("oneuptimeLang", kept.language);
    },
    { theme: data.theme, language: data.language || "en" },
  );
};

const openLicense: (page: Page, scenario?: string) => Promise<void> = async (
  page: Page,
  scenario: string = "ready",
): Promise<void> => {
  await onCloud(page);
  await page.goto(`/accounts/enterprise-license/${TOKEN}?license=${scenario}`);
  await expect(page.getByTestId("enterprise-license-page")).toBeVisible();
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
};

const shoot: (page: Page, name: string) => Promise<void> = async (
  page: Page,
  name: string,
): Promise<void> => {
  await page.screenshot({
    path: `${SCREENSHOTS}/enterprise-license-${name}.png`,
    fullPage: true,
  });
};

// A light box on a dark page: what the dark theme failed to recolour.
const lightBoxes: (page: Page) => Promise<Array<string>> = async (
  page: Page,
): Promise<Array<string>> => {
  return page.evaluate((): Array<string> => {
    const RGB: RegExp =
      /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/;
    const linear: (channel: number) => number = (channel: number): number => {
      const value: number = channel / 255;
      return value <= 0.03928
        ? value / 12.92
        : Math.pow((value + 0.055) / 1.055, 2.4);
    };
    const found: Array<string> = [];

    for (const element of Array.from(document.querySelectorAll("body *"))) {
      if (element.closest("[data-ou-logo-plate]")) {
        continue;
      }

      const box: DOMRect = element.getBoundingClientRect();
      const style: CSSStyleDeclaration = getComputedStyle(element);
      const match: RegExpExecArray | null = RGB.exec(style.backgroundColor);

      if (
        box.width < 4 ||
        box.height < 4 ||
        style.visibility === "hidden" ||
        !match ||
        (match[4] !== undefined && Number(match[4]) < 0.5)
      ) {
        continue;
      }

      const luminance: number =
        0.2126 * linear(Number(match[1])) +
        0.7152 * linear(Number(match[2])) +
        0.0722 * linear(Number(match[3]));

      if (luminance > 0.6) {
        const testId: string | null = element.getAttribute("data-testid");
        found.push(
          `${element.tagName.toLowerCase()}${testId ? `[${testId}]` : ""} ${style.backgroundColor}`,
        );
      }
    }

    return found;
  });
};

test.describe("an Enterprise license's page, from the link in the email", () => {
  test("the link's token leaves the address bar first, travels only in request bodies, and nothing measures the page", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await keep(context, { theme: "light" });
    await openLicense(page);

    expect(new URL(page.url()).pathname).toBe("/accounts/enterprise-license");
    expect(page.url()).not.toContain(TOKEN);

    const record: LicensePageRecord = await recordOf(page);

    expect(record.licensePageBodies).toEqual([
      { route: "details", body: { token: TOKEN } },
    ]);

    for (const address of record.addresses) {
      expect(address).not.toContain(TOKEN);
    }

    expect(record.unexpected).toEqual([]);
    expect(
      await page.evaluate((): unknown => {
        return (window as unknown as Record<string, unknown>)[
          "oneUptimeProductAnalyticsDisabled"
        ];
      }),
    ).toBe(true);
    expect(await page.locator('script[src*="googletagmanager"]').count()).toBe(
      0,
    );
  });

  for (const theme of ["light", "dark"] as const) {
    for (const [device, size] of [
      ["laptop", LAPTOP],
      ["phone", PHONE],
    ] as const) {
      test(`the license, how to apply it and its installations: ${theme}, on a ${device}`, async ({
        page,
        context,
      }: {
        page: Page;
        context: BrowserContext;
      }) => {
        await keep(context, { theme });
        await page.setViewportSize(size);
        await openLicense(page);

        await expect(page.getByTestId("enterprise-license-company")).toHaveText(
          "Acme Corporation",
        );
        // Active: its date is said once, under Valid until.
        await expect(
          page.getByTestId("enterprise-license-standing"),
        ).toHaveCount(0);
        await expect(page.getByTestId("enterprise-license-key")).toContainText(
          "ou-e••••Lb6d",
        );
        await expect(
          page.getByTestId("enterprise-license-installation"),
        ).toHaveCount(2);
        await expect(
          page.getByTestId("enterprise-license-link-note"),
        ).toContainText("it-ops@acme.com");
        await expectNoSidewaysScroll(page);

        if (theme === "dark") {
          expect(await lightBoxes(page)).toEqual([]);
        }

        await expectNoAxeViolations(page, {
          include: ["[data-testid='enterprise-license-page']"],
        });
        await shoot(page, `${theme}-${device}`);
      });
    }
  }

  test("the key: shown, copied and downloaded, each asked for with what it is for", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await keep(context, { theme: "light" });
    await page.setViewportSize(LAPTOP);
    await openLicense(page);

    await page.getByTestId("enterprise-license-key-show").click();
    await expect(page.getByTestId("enterprise-license-key")).toContainText(
      LICENSE_KEY,
    );
    await shoot(page, "key-shown");

    await page.getByTestId("enterprise-license-key-copy").click();
    await expect
      .poll(async (): Promise<string> => {
        return page.evaluate(async (): Promise<string> => {
          return navigator.clipboard.readText();
        });
      })
      .toBe(LICENSE_KEY);

    const downloading: Promise<Download> = page.waitForEvent("download");
    await page.getByTestId("enterprise-license-key-download").click();
    const download: Download = await downloading;

    expect(download.suggestedFilename()).toBe(
      "oneuptime-enterprise-license-key.txt",
    );

    // Asked for once, to show it: copying and downloading use what came.
    expect(
      (await recordOf(page)).licensePageBodies.filter(
        (request: { route: string }): boolean => {
          return request.route === "license-key";
        },
      ),
    ).toEqual([
      { route: "license-key", body: { token: TOKEN, action: "show" } },
    ]);
  });

  test("an offline license token for an installation with no internet", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await keep(context, { theme: "light" });
    await page.setViewportSize(LAPTOP);
    await openLicense(page);

    await page.getByRole("tab", { name: "Offline (Air-Gapped)" }).click();
    await page.getByTestId("enterprise-license-instance-id").fill(INSTANCE_ID);
    await page.getByRole("button", { name: "Create License Token" }).click();

    await expect(
      page.getByTestId("enterprise-license-offline-token"),
    ).toContainText(INSTANCE_ID);
    expect(
      (await recordOf(page)).licensePageBodies.find(
        (request: { route: string }): boolean => {
          return request.route === "offline-token";
        },
      ),
    ).toEqual({
      route: "offline-token",
      body: { token: TOKEN, instanceId: INSTANCE_ID },
    });

    await page.locator("summary").click();
    await expect(
      page.getByTestId("enterprise-license-gitops-values"),
    ).toContainText("existingSecret");
    await shoot(page, "offline-token");
  });

  // How the license stands, and where the page says what to do about it.
  for (const [scenario, saidIn] of [
    ["expiring", "enterprise-license-standing"],
    ["grace", "enterprise-license-standing"],
    ["expired", "enterprise-license-standing"],
    ["evaluation", "enterprise-license-evaluation"],
    ["limit", "enterprise-license-over-limit"],
  ] as const) {
    test(`a license that is ${scenario} says so first`, async ({
      page,
      context,
    }: {
      page: Page;
      context: BrowserContext;
    }) => {
      await keep(context, { theme: "light" });
      await page.setViewportSize(LAPTOP);
      await openLicense(page, scenario);

      await expect(page.getByTestId(saidIn)).toBeVisible();
      await shoot(page, `standing-${scenario}`);
    });
  }

  test("Persian: right to left, the key and the code left to right", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await keep(context, { theme: "light", language: "fa" });
    await page.setViewportSize(LAPTOP);
    await openLicense(page);

    await expect(page.getByTestId("enterprise-license-page")).toHaveAttribute(
      "dir",
      "rtl",
    );
    await expectNoSidewaysScroll(page);
    await shoot(page, "persian");
  });
});

test.describe("an Enterprise license's page, without a link that works", () => {
  test("a link that opens nothing says so, asks for an address, and says to check the inbox", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await keep(context, { theme: "light" });
    await page.setViewportSize(LAPTOP);
    await onCloud(page);
    await page.goto(`/accounts/enterprise-license/${TOKEN}?license=dead`);

    await expect(
      page.getByTestId("enterprise-license-link-did-not-work"),
    ).toBeVisible();
    await expectNoAxeViolations(page, { include: ["body"] });
    await shoot(page, "link-did-not-work");

    await page.getByTestId("email").fill("it-ops@acme.com");
    await page.getByRole("button", { name: "Email Me a Link" }).click();

    await expect(
      page.getByTestId("enterprise-license-link-sent"),
    ).toContainText("it-ops@acme.com");
    expect(
      (await recordOf(page)).licensePageBodies.find(
        (request: { route: string }): boolean => {
          return request.route === "request-link";
        },
      ),
    ).toEqual({ route: "request-link", body: { email: "it-ops@acme.com" } });
    await shoot(page, "link-sent");
  });

  test("too many links asked for says what to do, on a dark phone", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await keep(context, { theme: "dark" });
    await page.setViewportSize(PHONE);
    await onCloud(page);
    await page.goto("/accounts/enterprise-license?license=busy");

    await page.getByTestId("email").fill("it-ops@acme.com");
    await page.getByRole("button", { name: "Email Me a Link" }).click();

    await expect(
      page.getByText("Please use the link in the latest email"),
    ).toBeVisible();
    expect(await lightBoxes(page)).toEqual([]);
    await expectNoSidewaysScroll(page);
    await shoot(page, "too-many-links-dark-phone");
  });
});
