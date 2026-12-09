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
 * Self Hosted > WhatsApp Integration (self-hosted/whatsapp-integration):
 * the end-to-end guide for connecting Meta WhatsApp Business on a self-hosted
 * OneUptime server, held to the real Admin Dashboard settings page, backend
 * endpoints, and every translated docs language.
 */

const PAGE: string = "self-hosted/whatsapp-integration";
const NAV_TITLE: string = "WhatsApp Integration";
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

describe("WhatsApp Integration, in English", () => {
  test("is in the Self Hosted section of the nav, after Telegram Integration", () => {
    const nav: string = source("App/FeatureSet/Docs/Utils/Nav.ts");
    const telegram: number = nav.indexOf(
      'url: "/docs/self-hosted/telegram-integration"',
    );
    const thisPage: number = nav.indexOf(`url: "/docs/${PAGE}"`);

    expect(telegram).toBeGreaterThan(-1);
    expect(thisPage).toBeGreaterThan(telegram);
    expect(nav).toContain(`title: "${NAV_TITLE}",`);
    expect(english.split("\n")[0]).toBe(`# ${NAV_TITLE}`);
  });

  test("matches the redesigned Admin Dashboard Settings > WhatsApp labels and routes", () => {
    const adminPage: string = source(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/WhatsApp/Index.tsx",
    );
    const whatsAppApi: string = source(
      "App/FeatureSet/Notification/API/WhatsApp.ts",
    );

    expect(adminPage).toContain('title="Connect WhatsApp"');
    expect(adminPage).toContain('title: "Check Approval Status"');
    expect(adminPage).toContain('title: "Browse All Templates"');
    expect(adminPage).toContain('"Generate Verify Token"');
    expect(adminPage).toContain('title: "Edit Webhook Settings"');
    expect(adminPage).toContain('title: "Edit Meta IDs"');
    expect(whatsAppApi).toContain('"/connect"');
    expect(whatsAppApi).toContain('"/verify-connection"');
    expect(whatsAppApi).toContain('"/generate-webhook-token"');
    expect(whatsAppApi).toContain('"/templates-status"');

    for (const phrase of [
      "**Connect WhatsApp**",
      "**Save credentials without verifying**",
      "**Message Templates**",
      "**Browse All Templates**",
      "**Check Approval Status**",
      "**More settings**",
      "**Generate Verify Token**",
      "**Edit Webhook Settings**",
      "**Edit Meta IDs**",
      "**Project Settings → Notifications → Notification Channels**",
      "**Billing Admin**",
      "**Manage Billing**",
      "`oneuptime_test_notification`",
      "`oneuptime_verification_code`",
      "`POST /api/notification/whatsapp/webhook`",
      "`X-Hub-Signature-256`",
    ]) {
      expect(english).toContain(phrase);
    }
  });

  test("links cleanly to Notification Methods, Behind a VPN or Firewall, Notification Delivery Metrics, and Telegram Integration", () => {
    for (const target of [
      "/docs/notifications/notification-methods",
      "/docs/self-hosted/behind-a-firewall#whatsapp",
      "/docs/self-hosted/notification-delivery-metrics",
      "/docs/self-hosted/telegram-integration",
    ]) {
      expect(english).toContain(`](${target})`);
    }
  });
});

describe.each(TRANSLATIONS)(
  "WhatsApp Integration, in %s",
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
