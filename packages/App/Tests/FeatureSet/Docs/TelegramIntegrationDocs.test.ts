import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { hasPage, readPage } from "./DocsContentSupport";
import { lineShape } from "./DocsPageShape";
import {
  anchorProblems,
  cardLines,
  cardTargets,
  inlineCode,
  navTitle,
  tableShape,
} from "./DocsTranslationChecks";
import { describe, expect, it, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Self Hosted > Telegram Integration (self-hosted/telegram-integration):
 * the end-to-end guide for connecting a Telegram bot on a self-hosted
 * OneUptime server, held to the real Admin Dashboard settings page, backend
 * endpoints, and every translated docs language.
 */

const PAGE: string = "self-hosted/telegram-integration";
const NAV_TITLE: string = "Telegram Integration";
const PACKAGES_DIR: string = path.resolve(__dirname, "../../../..");

const TRANSLATIONS: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

const LINK_ADDRESS: RegExp = /\]\(([^)\s]+)\)/g;

function source(relativePath: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relativePath), "utf8");
}

function linksOut(markdown: string): Array<string> {
  return [...markdown.matchAll(LINK_ADDRESS)]
    .map((match: RegExpMatchArray): string => {
      return match[1]!;
    })
    .filter((address: string): boolean => {
      return !address.startsWith("#");
    });
}

const english: string = readPage("en", PAGE);

describe("Telegram Integration, in English", () => {
  test("is in the Self Hosted section of the nav, after SMS and Call Gateway", () => {
    const nav: string = source("App/FeatureSet/Docs/Utils/Nav.ts");
    const smsGateway: number = nav.indexOf(
      'url: "/docs/self-hosted/sms-and-call-gateway"',
    );
    const thisPage: number = nav.indexOf(`url: "/docs/${PAGE}"`);

    expect(smsGateway).toBeGreaterThan(-1);
    expect(thisPage).toBeGreaterThan(smsGateway);
    expect(nav).toContain(`title: "${NAV_TITLE}",`);
    expect(english.split("\n")[0]).toBe(`# ${NAV_TITLE}`);
  });

  test("matches the redesigned Admin Dashboard Settings > Telegram labels and routes", () => {
    const adminPage: string = source(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/Telegram/Index.tsx",
    );
    const telegramApi: string = source(
      "App/FeatureSet/Notification/API/Telegram.ts",
    );

    expect(adminPage).toContain('title="Connect Bot"');
    expect(adminPage).toContain('title: "Poll Telegram for Messages",');
    expect(adminPage).toContain('title="Register Webhook"');
    expect(adminPage).toContain('title="Check Status"');
    expect(adminPage).toContain('title="Rotate Secret"');
    expect(telegramApi).toContain('"/connect"');
    expect(telegramApi).toContain('"/register-webhook"');
    expect(telegramApi).toContain('"/webhook-info"');

    for (const phrase of [
      "**Connect Bot**",
      "**Poll Telegram for Messages**",
      "**More settings**",
      "**Register Webhook**",
      "**Check Status**",
      "**Rotate Secret**",
      "**Project Settings → Notifications → Notification Channels**",
      "**Billing Admin**",
      "**Manage Billing**",
      "`POST /api/notification/telegram/webhook`",
      "`149.154.160.0/20`",
      "`91.108.4.0/22`",
    ]) {
      expect(english).toContain(phrase);
    }
  });

  test("links cleanly to Notification Methods, Behind a VPN or Firewall, Telegram Workflow Step, and Notification Delivery Metrics", () => {
    for (const target of [
      "/docs/notifications/notification-methods",
      "/docs/self-hosted/behind-a-firewall#telegram",
      "/docs/integrations/telegram",
      "/docs/self-hosted/notification-delivery-metrics",
    ]) {
      expect(english).toContain(`](${target})`);
    }
  });
});

describe.each(TRANSLATIONS)(
  "Telegram Integration, in %s",
  (language: string) => {
    it("is translated", () => {
      expect(hasPage(language, PAGE)).toBe(true);
    });

    const translated: () => string = (): string => {
      return readPage(language, PAGE);
    };

    it("is titled as its nav link", () => {
      const title: string = navTitle(language, NAV_TITLE);

      expect(title).toBeTruthy();
      expect(translated().split("\n")[0]).toBe(`# ${title}`);
    });

    it("keeps every line where the English page has it", () => {
      expect(lineShape(translated())).toEqual(lineShape(english));
    });

    it("keeps the English page's code, tables and links", () => {
      expect(inlineCode(translated())).toEqual(inlineCode(english));
      expect(tableShape(translated())).toEqual(tableShape(english));
      expect(linksOut(translated())).toEqual(linksOut(english));
      expect(cardTargets(cardLines(translated()))).toEqual(
        cardTargets(cardLines(english)),
      );
    });

    it("links only to headings it has", () => {
      expect(anchorProblems(language, PAGE)).toEqual([]);
    });
  },
);
