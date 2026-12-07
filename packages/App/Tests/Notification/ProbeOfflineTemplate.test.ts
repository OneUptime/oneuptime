import Handlebars from "handlebars";
import fs from "fs";
import Path from "path";
import ProbeOfflineReport, {
  GLOBAL_PROBE_OFFLINE_EMAIL_REASON,
  PROJECT_PROBE_OFFLINE_EMAIL_REASON,
  ProbeOfflineChecks,
} from "Common/Server/Utils/Probe/ProbeOfflineReport";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import { decodeHtmlEntities, visibleText } from "Common/Tests/Helpers/HtmlText";
import { beforeAll, describe, expect, test } from "@jest/globals";

/*
 * Registers the product's real `ifCond` / `ifNotCond` / `concat` helpers on
 * the shared Handlebars instance as a side effect of import, so this suite
 * renders with the helpers MailService renders with. The partials are
 * registered from disk below.
 */
import "../../FeatureSet/Notification/Utils/Handlebars";

/*
 * THE EMAIL ABOUT A PROBE THAT CANNOT REACH THE INTERNET (#12968).
 *
 * Built from the vars the offline report route hands it
 * (ProbeOfflineReport.getEmailVars) and rendered the way MailService
 * renders it. It says what is wrong - not that the probe is offline or
 * powered off: it is connected, it sent the report - that it comes at most
 * once a day for each probe, and why the reader was told. The probe's name,
 * description and hostname are text, never markup.
 */

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Notification",
  "Templates",
);

const XSS_NAME: string = '<img src=x onerror="alert(1)">';
const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");
const PROJECT_ID: ObjectID = new ObjectID(
  "6f1c2b9a-1111-4111-8111-111111111111",
);

const NO_INTERNET: ProbeOfflineChecks = {
  isWebsiteCheckOffline: true,
  isPingCheckOffline: true,
  isPortCheckOffline: true,
};

function render(vars: Dictionary<string>): string {
  const source: string = fs.readFileSync(
    Path.resolve(TEMPLATES_DIR, EmailTemplateType.ProbeOffline),
    { encoding: "utf8" },
  );

  return Handlebars.compile(source)({ year: "2026", ...vars }).toString();
}

function vars(
  overrides: Partial<Parameters<typeof ProbeOfflineReport.getEmailVars>[0]>,
): Dictionary<string> {
  return ProbeOfflineReport.getEmailVars({
    probeName: "Office",
    probeDescription: "The office network",
    projectId: PROJECT_ID,
    probeId: PROBE_ID,
    hostname: "office-1",
    emailReason: PROJECT_PROBE_OFFLINE_EMAIL_REASON,
    checks: NO_INTERNET,
    ...overrides,
  });
}

/*
 * The detail card, label -> value, matched only when the value holds no
 * markup at all: a name rendered as live HTML drops its row.
 */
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

describe("ProbeOffline.hbs", () => {
  test("says what is wrong, not that the probe is offline", () => {
    const html: string = render(vars({}));
    const text: string = visibleText(html);

    expect(heading(html)).toBe(
      "ACTION REQUIRED: OneUptime Probe cannot reach the internet.",
    );
    expect(text).toContain(
      "The OneUptime Probe below is connected, but when it started it could not reach the internet, so the monitors it checks may report resources offline that are up.",
    );
    expect(text).not.toMatch(/powered off|is offline/i);
  });

  test("names the probe, and says what failed", () => {
    expect(detailFields(render(vars({})))).toEqual({
      "Probe Name:": "Office",
      "Probe Description:": "The office network",
      "Project ID:": PROJECT_ID.toString(),
      "Probe ID:": PROBE_ID.toString(),
      "Hostname:": "office-1",
      "Issue:": ProbeOfflineReport.describeIssue(NO_INTERNET),
    });
  });

  test("says it comes at most once a day, and why the reader was told", () => {
    const text: string = visibleText(
      render(vars({ emailReason: GLOBAL_PROBE_OFFLINE_EMAIL_REASON })),
    );

    expect(text).toContain(
      "You get this email at most once a day for each probe.",
    );
    expect(text).toContain(GLOBAL_PROBE_OFFLINE_EMAIL_REASON);
  });

  test("a global probe says so", () => {
    expect(
      detailFields(render(vars({ projectId: null })))["Global Probe:"],
    ).toBe("This is a global probe.");
  });

  test("a probe's name, description and hostname are text, never markup", () => {
    const html: string = render(
      vars({
        probeName: XSS_NAME,
        probeDescription: XSS_NAME,
        hostname: XSS_NAME,
      }),
    );

    expect(html).not.toContain("<img src=x");
    expect(detailFields(html)["Probe Name:"]).toBe(XSS_NAME);
    expect(detailFields(html)["Probe Description:"]).toBe(XSS_NAME);
    expect(detailFields(html)["Hostname:"]).toBe(XSS_NAME);
  });
});
