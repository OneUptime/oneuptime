import Handlebars from "handlebars";
import fs from "fs";
import Path from "path";
import XcpNgApiTokenExpiryNotice, {
  MOST_POOLS_NAMED,
  XcpNgApiTokenExpiryNoticeContent,
  XcpNgApiTokenExpiryNoticeFacts,
  XcpNgApiTokenExpiryNoticeRecipient,
  XcpNgApiTokenExpiryStep,
} from "Common/Server/Utils/XcpNg/XcpNgApiTokenExpiryNotice";
import { Say } from "Common/Types/Call/CallRequest";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import Timezone from "Common/Types/Timezone";
import { ClockFormat } from "Common/Types/UserClock";
import { hasWhatsAppTemplate } from "Common/Types/WhatsApp/WhatsAppEventTemplates";
import {
  decodeHtmlEntities,
  htmlAsText,
  visibleText,
} from "Common/Tests/Helpers/HtmlText";
import { beforeAll, describe, expect, test } from "@jest/globals";

/*
 * Registers the product's real `ifCond` / `ifNotCond` / `concat` helpers on
 * the shared Handlebars instance as a side effect of import, so this suite
 * renders with the helpers MailService renders with. The partials are
 * registered from disk below.
 */
import "../../FeatureSet/Notification/Utils/Handlebars";

/*
 * What a connection's people are told before its Xen Orchestra API token
 * expires (#11316), on every channel, built the way the job builds it
 * (XcpNgApiTokenExpiryNotice.buildContent) and the email rendered the way
 * MailService renders it: the template the envelope names, on the shared
 * Handlebars instance with the real partials and helpers. So a var the
 * template stops reading, or a branch the builder never selects, fails here.
 *
 * Every channel is sent in English, the one language OneUptime writes a
 * person's notifications in: the envelope names no language of its own, so
 * MailService writes it as written here. The expiry is the one thing that
 * reads differently for each reader - in their own time zone, on their own
 * 12- or 24-hour clock - and each case is held below.
 */

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Notification",
  "Templates",
);

const EDIT_LINK: string =
  "https://oneuptime.example.com/dashboard/6f1c2b9a-1111-4111-8111-111111111111/xcp-ng/connections/7a2d3c4b-2222-4222-8222-222222222222?edit=connection";
const PREFERENCES_URL: string =
  "https://oneuptime.example.com/dashboard/6f1c2b9a-1111-4111-8111-111111111111/user-settings/notification-settings";
const XSS_NAME: string = '<img src=x onerror="alert(1)">';

// 16:00 UTC: 17:00 in Berlin, 11:00 AM in New York.
const EXPIRES_AT: Date = new Date("2026-12-12T16:00:00.000Z");

const BERLIN_24: XcpNgApiTokenExpiryNoticeRecipient = {
  timezone: Timezone.EuropeBerlin,
  clockFormat: ClockFormat.TwentyFourHour,
  isOwner: true,
};

const NEW_YORK_12: XcpNgApiTokenExpiryNoticeRecipient = {
  timezone: Timezone.AmericaNew_York,
  clockFormat: ClockFormat.TwelveHour,
  isOwner: true,
};

const NO_ZONE: XcpNgApiTokenExpiryNoticeRecipient = { isOwner: true };

function templateSource(name: string): string {
  return fs.readFileSync(Path.resolve(TEMPLATES_DIR, name), {
    encoding: "utf8",
  });
}

function facts(
  overrides: Partial<XcpNgApiTokenExpiryNoticeFacts> = {},
): XcpNgApiTokenExpiryNoticeFacts {
  return {
    connectionName: "Paris XO",
    projectName: "Acme Production",
    expiresAt: EXPIRES_AT,
    step: XcpNgApiTokenExpiryStep.TwoWeeks,
    now: new Date(EXPIRES_AT.getTime() - 14 * 24 * 60 * 60 * 1000),
    poolNames: ["Lab", "Production"],
    editConnectionLink: EDIT_LINK,
    ...overrides,
  };
}

function build(
  overrides: Partial<XcpNgApiTokenExpiryNoticeFacts> = {},
  recipient: XcpNgApiTokenExpiryNoticeRecipient = BERLIN_24,
): XcpNgApiTokenExpiryNoticeContent {
  return XcpNgApiTokenExpiryNotice.buildContent({
    facts: facts(overrides),
    recipient: recipient,
  });
}

// What MailService.compileEmailBody does with an envelope.
function render(
  content: XcpNgApiTokenExpiryNoticeContent,
  extraVars: Dictionary<string> = {},
): string {
  const templateType: EmailTemplateType | undefined =
    content.emailEnvelope.templateType;

  if (!templateType) {
    throw new Error("The envelope does not name a template");
  }

  const vars: Dictionary<string | JSONObject> = {
    year: "2026",
    ...content.emailEnvelope.vars,
    ...extraVars,
  };

  return Handlebars.compile(templateSource(templateType))(vars).toString();
}

interface Anchor {
  href: string;
  text: string;
  isButton: boolean;
}

function anchors(html: string): Array<Anchor> {
  return Array.from(html.matchAll(/<a\b([^>]*)>([\s\S]*?)<\/a>/gi)).map(
    (match: RegExpMatchArray): Anchor => {
      const attributes: string = match[1] ?? "";

      return {
        href: decodeHtmlEntities(
          attributes.match(/\bhref="([^"]*)"/i)?.[1] ?? "",
        ),
        text: htmlAsText(match[2] ?? "").trim(),
        isButton: attributes.includes("st-Button-link"),
      };
    },
  );
}

// The detail card, label -> value, for values that hold no markup.
function detailFields(html: string): Dictionary<string> {
  const fields: Dictionary<string> = {};

  for (const match of html.matchAll(
    /<p class="st-DetailCard-label"[^>]*>([^<]*)<\/p>\s*<div class="st-DetailCard-value"[^>]*>([^<]*)<\/div>/g,
  )) {
    fields[decodeHtmlEntities(match[1] ?? "").trim()] = decodeHtmlEntities(
      match[2] ?? "",
    ).trim();
  }

  return fields;
}

/*
 * A detail card's value given as HTML (the `text` slot: a date in several
 * zones, a <br/> between them), as the reader reads it: one line a zone.
 */
function htmlFieldLines(html: string, label: string): Array<string> {
  for (const match of html.matchAll(
    /<p class="st-DetailCard-label"[^>]*>([^<]*)<\/p>\s*<div class="st-DetailCard-value st-Rich"[^>]*>([\s\S]*?)<\/div>/g,
  )) {
    if (decodeHtmlEntities(match[1] ?? "").trim() === label) {
      return (match[2] ?? "")
        .split(/<br\s*\/?>/i)
        .map((line: string): string => {
          return htmlAsText(line).trim();
        })
        .filter((line: string): boolean => {
          return line.length > 0;
        });
    }
  }

  return [];
}

function heading(html: string): string {
  return decodeHtmlEntities(
    html.match(/<h1\b[^>]*>([\s\S]*?)<\/h1>/i)?.[1] ?? "",
  ).trim();
}

beforeAll(() => {
  const partialsDir: string = Path.resolve(TEMPLATES_DIR, "Partials");

  for (const filename of fs.readdirSync(partialsDir)) {
    const matches: RegExpMatchArray | null = filename.match(/^(.*)\.hbs$/);

    if (!matches) {
      continue;
    }

    Handlebars.registerPartial(
      matches[1]!,
      fs.readFileSync(Path.resolve(partialsDir, filename), {
        encoding: "utf8",
      }),
    );
  }
});

describe("XcpNgApiTokenExpiring.hbs", () => {
  test("is the template the notice names, under the notice's own setting, in English", () => {
    const content: XcpNgApiTokenExpiryNoticeContent = build();

    expect(content.emailEnvelope.templateType).toBe(
      EmailTemplateType.XcpNgApiTokenExpiring,
    );
    expect(EmailTemplateType.XcpNgApiTokenExpiring).toBe(
      "XcpNgApiTokenExpiring.hbs",
    );
    expect(
      fs.existsSync(Path.resolve(TEMPLATES_DIR, "XcpNgApiTokenExpiring.hbs")),
    ).toBe(true);
    expect(XcpNgApiTokenExpiryNotice.EVENT_TYPE).toBe(
      NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION,
    );
    // No language of its own: MailService writes it in English, as written.
    expect(
      (content.emailEnvelope as { language?: string }).language,
    ).toBeUndefined();
  });

  test("says which connection, when its token expires and what stops without it", () => {
    const html: string = render(build());
    const text: string = visibleText(html);

    expect(heading(html)).toBe(
      "The Xen Orchestra API token of Paris XO expires in 14 days",
    );
    expect(text).toContain(
      "Metrics keep coming without the token; alarms, backups and missing patches stop when it expires.",
    );
    expect(detailFields(html)).toMatchObject({
      "Connection:": "Paris XO",
      "Project:": "Acme Production",
    });
    // Not the last day: no warning.
    expect(text).not.toContain("This is the token's last day.");
  });

  test("writes the expiry in the reader's own zone, on their own clock", () => {
    expect(
      htmlFieldLines(render(build({}, BERLIN_24)), "Token Expires:"),
    ).toEqual(["Dec 12, 2026, 17:00 CET"]);
    expect(
      htmlFieldLines(render(build({}, NEW_YORK_12)), "Token Expires:"),
    ).toEqual(["Dec 12, 2026, 11:00 AM EST"]);

    // A reader who set no zone: one line a zone, as every owner email.
    const noZone: Array<string> = htmlFieldLines(
      render(build({}, NO_ZONE)),
      "Token Expires:",
    );
    expect(noZone.length).toBeGreaterThan(1);
    expect(noZone).toContain("Dec 12, 2026, 4:00 PM UTC");
    expect(noZone).toContain("Dec 12, 2026, 11:00 AM EST");
  });

  test("on its last day, says so first", () => {
    const text: string = visibleText(
      render(
        build({
          step: XcpNgApiTokenExpiryStep.LastDay,
          now: new Date(EXPIRES_AT.getTime() - 20 * 60 * 60 * 1000),
        }),
      ),
    );

    expect(text).toContain(
      "This is the token's last day. Xen Orchestra forgets a token the moment it expires.",
    );
    expect(text).toContain(
      "The Xen Orchestra API token of Paris XO expires within a day",
    );
  });

  test("lists the pools it reads - ten at most, the rest counted - and none when it reads none", () => {
    const text: string = visibleText(render(build()));

    expect(text).toContain("Pools it reads");

    // In the order the job reads them, under their heading.
    const pools: string = text.slice(text.indexOf("Pools it reads"));
    expect(pools.indexOf("Lab")).toBeLessThan(pools.indexOf("Production"));

    const many: Array<string> = Array.from(
      { length: MOST_POOLS_NAMED + 3 },
      (_: unknown, index: number): string => {
        return `Pool ${String(index + 1).padStart(2, "0")}`;
      },
    );
    const manyText: string = visibleText(render(build({ poolNames: many })));

    expect(manyText).toContain("Pool 10");
    expect(manyText).not.toContain("Pool 11");
    expect(manyText).toContain("and 3 more pools");

    expect(
      visibleText(render(build({ poolNames: [...many.slice(0, 11)] }))),
    ).toContain("and 1 more pool");
    expect(visibleText(render(build({ poolNames: [] })))).not.toContain(
      "Pools it reads",
    );
  });

  test("Edit Connection is its one button, and opens the dialog to enter the new token", () => {
    const html: string = render(build(), {
      notificationPreferencesUrl: PREFERENCES_URL,
    });

    expect(
      anchors(html).filter((anchor: Anchor): boolean => {
        return anchor.isButton;
      }),
    ).toEqual([{ href: EDIT_LINK, text: "Edit Connection", isButton: true }]);
    expect(visibleText(html)).toContain(
      "Create a new token for the read-only Xen Orchestra user - in its user settings, or with xo-cli create-token - and enter it under API Token with Edit Connection.",
    );
    expect(
      anchors(html).some((anchor: Anchor): boolean => {
        return anchor.href === PREFERENCES_URL;
      }),
    ).toBe(true);
  });

  test("says it is told at each step once, and why the reader is told", () => {
    const owner: string = visibleText(render(build()));

    expect(owner).toContain(
      "You are told two weeks before the token expires and again on its last day, once at each. Enter a new token and these stop.",
    );
    expect(owner).toContain(
      "You are receiving this email because you own an XCP-ng pool this connection reads.",
    );

    const projectOwner: string = visibleText(
      render(build({}, { ...BERLIN_24, isOwner: false })),
    );

    expect(projectOwner).toContain(
      "You are receiving this email because no owners have been added to the XCP-ng pools this connection reads and you are an owner of the project.",
    );
  });

  test("writes a connection's or a pool's name as text, never as markup", () => {
    const html: string = render(
      build({ connectionName: XSS_NAME, poolNames: [XSS_NAME] }),
    );

    expect(html).not.toContain(XSS_NAME);
    expect(visibleText(html)).toContain(XSS_NAME);
  });

  test("a name with braces never makes an expression of the subject", () => {
    expect(build({ connectionName: "{{year}} XO" }).emailEnvelope.subject).toBe(
      "[XCP-ng] The Xen Orchestra API token of year XO expires in 14 days",
    );
  });
});

describe("the short channels", () => {
  test("the SMS stands alone: the connection, when on the reader's clock, what stops, and the link", () => {
    expect(build({}, BERLIN_24).smsMessage.message).toContain(
      "XCP-ng connection Paris XO: its Xen Orchestra API token expires in 14 days, on Dec 12, 2026, 17:00 CET. Metrics keep coming without it; alarms, backups and missing patches stop. Enter a new token with Edit Connection: " +
        EDIT_LINK,
    );
    expect(build({}, NEW_YORK_12).smsMessage.message).toContain(
      "on Dec 12, 2026, 11:00 AM EST.",
    );
    // One zone on a phone: UTC for a reader who set none.
    expect(build({}, NO_ZONE).smsMessage.message).toContain(
      "on Dec 12, 2026, 4:00 PM UTC.",
    );
  });

  test("the call says the line and what to do, on the reader's clock", () => {
    // The call's one part: what it says.
    const call: string = (
      build({}, BERLIN_24).callRequestMessage.data[0] as Say
    ).sayMessage;

    expect(call).toContain("This is a message from OneUptime.");
    expect(call).toContain("on Dec 12, 2026, 17:00 CET.");
    expect(call).toContain(
      "Create a new read-only token in Xen Orchestra, and enter it with Edit Connection",
    );
  });

  test("the push is a tap away from Edit Connection, and stays on the token's last day", () => {
    const twoWeeks: XcpNgApiTokenExpiryNoticeContent = build();
    const lastDay: XcpNgApiTokenExpiryNoticeContent = build({
      step: XcpNgApiTokenExpiryStep.LastDay,
    });

    expect(twoWeeks.pushNotificationMessage.title).toBe(
      "The Xen Orchestra API token of Paris XO expires in 14 days",
    );
    expect(JSON.stringify(twoWeeks.pushNotificationMessage)).toContain(
      EDIT_LINK,
    );
    expect(twoWeeks.pushNotificationMessage.requireInteraction).toBe(false);
    expect(lastDay.pushNotificationMessage.requireInteraction).toBe(true);
  });

  test("WhatsApp sends it nowhere: no approved template says this, so no switch offers it", () => {
    expect(
      hasWhatsAppTemplate(
        NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION,
      ),
    ).toBe(false);
  });
});
