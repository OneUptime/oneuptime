import Handlebars from "handlebars";
import fs from "fs";
import Path from "path";
import RunnerConnectionNotification, {
  RunnerConnectionChange,
  RunnerConnectionNotificationContent,
  RunnerConnectionNotificationInput,
} from "Common/Server/Utils/Runner/RunnerConnectionNotification";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import Timezone from "Common/Types/Timezone";
import {
  decodeHtmlEntities,
  htmlAsText,
  visibleText,
} from "Common/Tests/Helpers/HtmlText";
import { beforeAll, describe, expect, test } from "@jest/globals";

/*
 * Registers the product's real helpers on the shared Handlebars instance as
 * a side effect of import, so this suite renders with the helpers
 * MailService renders with. The partials are registered from disk below.
 */
import "../../FeatureSet/Notification/Utils/Handlebars";

/*
 * The email a Runner's owners get when it goes offline, and when it is back
 * (OneUptime issue #12963). Built the way Workers Runner:UpdateLiveStatus
 * builds it - RunnerConnectionNotification.buildContent - and rendered the
 * way MailService renders it, so a var the template stops reading, or a
 * branch the builder never selects, fails here.
 */

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Notification",
  "Templates",
);

const RUNNER_ID: string = "7a2d3c4b-2222-4222-8222-222222222222";
const VIEW_RUNNER_LINK: string = `https://oneuptime.example.com/dashboard/6f1c2b9a-1111-4111-8111-111111111111/runbooks/runners/${RUNNER_ID}`;
const PREFERENCES_URL: string =
  "https://oneuptime.example.com/dashboard/6f1c2b9a-1111-4111-8111-111111111111/user-settings/notification-settings";
const XSS_NAME: string = '<img src=x onerror="alert(1)">';
const LAST_HEARTBEAT: Date = new Date("2026-12-04T11:54:30.000Z");

function templateSource(name: string): string {
  return fs.readFileSync(Path.resolve(TEMPLATES_DIR, name), {
    encoding: "utf8",
  });
}

function build(
  overrides: Partial<RunnerConnectionNotificationInput> = {},
): RunnerConnectionNotificationContent {
  return RunnerConnectionNotification.buildContent({
    change: RunnerConnectionChange.WentOffline,
    runnerId: RUNNER_ID,
    runnerName: "office-runner",
    runnerDescription: "Runs the office runbooks",
    projectName: "Acme Production",
    lastHeartbeat: LAST_HEARTBEAT,
    timezones: [Timezone.EtcUTC],
    use12HourFormat: false,
    viewRunnerLink: VIEW_RUNNER_LINK,
    isOwner: true,
    ...overrides,
  });
}

// What MailService.compileEmailBody does with an envelope.
function render(
  content: RunnerConnectionNotificationContent,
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

describe("RunnerConnectionStatusChange.hbs", () => {
  test("is the template the notice names, under the Runner status changed setting", () => {
    expect(build().emailEnvelope.templateType).toBe(
      EmailTemplateType.RunnerConnectionStatusChange,
    );
    expect(EmailTemplateType.RunnerConnectionStatusChange).toBe(
      "RunnerConnectionStatusChange.hbs",
    );
    expect(RunnerConnectionNotification.EVENT_TYPE).toBe(
      NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION,
    );
  });

  test("offline: which Runner, since when, what waits, and what to check", () => {
    const html: string = render(build());
    const text: string = visibleText(html);

    expect(heading(html)).toBe("office-runner is offline");
    expect(text).toContain(
      "Runner office-runner has not heartbeated for 5 minutes. Until it is back, the runbook steps and AI code fixes sent to it wait, and a runbook step fails if it is not back in time.",
    );
    expect(text).toContain(
      "Check that the Runner's container is running and can reach OneUptime, and read its log.",
    );
    expect(detailFields(html)).toMatchObject({
      "Runner Name:": "office-runner",
      "Runner Description:": "Runs the office runbooks",
      "Runner Status:": "Offline",
      "Project:": "Acme Production",
    });
    // The last heartbeat, in the reader's time zone.
    expect(text).toContain("Last Heartbeat:");
    expect(text).toContain("11:54");
    expect(text).toContain(
      "You are told once when this Runner goes offline, and once when it is back.",
    );
  });

  test("back online: says so, with nothing to check", () => {
    const html: string = render(
      build({ change: RunnerConnectionChange.BackOnline }),
    );
    const text: string = visibleText(html);

    expect(heading(html)).toBe("office-runner is back online");
    expect(text).toContain(
      "Runner office-runner is heartbeating again, and runs the runbook steps and AI code fixes sent to it.",
    );
    expect(detailFields(html)["Runner Status:"]).toBe("Online");
    expect(text).not.toContain("Check that the Runner's container");
  });

  test("links the Runner's page as its one button, with the preferences link", () => {
    const links: Array<Anchor> = anchors(
      render(build(), { notificationPreferencesUrl: PREFERENCES_URL }),
    );

    expect(
      links.filter((anchor: Anchor): boolean => {
        return anchor.isButton;
      }),
    ).toEqual([
      { href: VIEW_RUNNER_LINK, text: "View Runner", isButton: true },
    ]);
    expect(
      links.some((anchor: Anchor): boolean => {
        return anchor.href === PREFERENCES_URL;
      }),
    ).toBe(true);
  });

  test("says why the reader is told: an owner of the Runner, or of the project in place of its owners", () => {
    expect(visibleText(render(build({ isOwner: true })))).toContain(
      "You are receiving this email because you are the owner of this resource.",
    );
    expect(visibleText(render(build({ isOwner: false })))).toContain(
      "You are receiving this email because no owners have been added to this resource and you are the owner of the project.",
    );
  });

  test("a Runner's name, description and project are text, never markup", () => {
    const html: string = render(
      build({
        runnerName: XSS_NAME,
        runnerDescription: XSS_NAME,
        projectName: XSS_NAME,
      }),
    );

    expect(html).not.toContain("<img src=x");
    expect(heading(html)).toBe(`${XSS_NAME} is offline`);
    expect(detailFields(html)["Runner Name:"]).toBe(XSS_NAME);
    expect(detailFields(html)["Runner Description:"]).toBe(XSS_NAME);
    expect(detailFields(html)["Project:"]).toBe(XSS_NAME);
  });

  test("a Runner without a description has no Description row", () => {
    expect(
      detailFields(render(build({ runnerDescription: null }))),
    ).not.toHaveProperty("Runner Description:");
  });

  test("names the installation's product, never OneUptime, when it goes by another name", () => {
    const text: string = visibleText(
      render(build(), {
        brandProductName: "Acme Monitor",
        isBrandRenamed: "true",
      }),
    );

    expect(text).toContain(
      "Check that the Runner's container is running and can reach Acme Monitor, and read its log.",
    );
    expect(text).not.toContain("OneUptime");
  });
});

describe("the other channels", () => {
  test("the subject is sent as it is: a Runner named with braces is never compiled", () => {
    const content: RunnerConnectionNotificationContent = build({
      runnerName: "runner {{ .Values.tag }}",
    });

    expect(content.emailEnvelope.isSubjectLiteral).toBe(true);
    expect(content.emailEnvelope.subject).toBe(
      "[Runner Offline] runner {{ .Values.tag }}",
    );
    expect(
      build({ change: RunnerConnectionChange.BackOnline }).emailEnvelope
        .subject,
    ).toBe("[Runner Back Online] office-runner");
  });

  test("SMS, a call and push say the line; a push replaces the Runner's last one", () => {
    const offline: RunnerConnectionNotificationContent = build();
    const back: RunnerConnectionNotificationContent = build({
      change: RunnerConnectionChange.BackOnline,
    });

    expect(offline.smsMessage.message).toContain(
      "Runner office-runner has not heartbeated for 5 minutes.",
    );
    expect(back.smsMessage.message).toContain(
      "Runner office-runner is heartbeating again",
    );
    expect(offline.callRequestMessage.data[0]).toEqual({
      sayMessage: expect.stringContaining(
        "Runner office-runner has not heartbeated for 5 minutes.",
      ),
    });
    expect(offline.pushNotificationMessage.title).toBe(
      "office-runner is offline",
    );
    expect(offline.pushNotificationMessage.clickAction).toBe(VIEW_RUNNER_LINK);
    expect(offline.pushNotificationMessage.tag).toBe(
      back.pushNotificationMessage.tag,
    );
    expect(offline.pushNotificationMessage.tag).toContain(RUNNER_ID);
    // No WhatsApp: no approved template says this.
    expect(Object.keys(offline)).not.toContain("whatsAppMessage");
  });
});
