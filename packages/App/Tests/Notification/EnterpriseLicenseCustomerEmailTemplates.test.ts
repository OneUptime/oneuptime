import Handlebars from "handlebars";
import fs from "fs";
import Path from "path";
import { beforeAll, describe, expect, test } from "@jest/globals";
import { visibleText } from "Common/Tests/Helpers/HtmlText";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { registerEmailLanguageHelpers } from "../../FeatureSet/Notification/Utils/EmailLanguage";

import "../../FeatureSet/Notification/Utils/Handlebars";

registerEmailLanguageHelpers(Handlebars);

/*
 * THE EMAILS AN ENTERPRISE LICENSE'S CUSTOMER GETS (#13779), as rendered.
 *
 * ee/Server/LicenseServer/CustomerAccess/LicenseCustomerEmails fills them:
 * the license, a link of their own to the license page for each contact,
 * and the address where anyone can ask for a new link. The license key is
 * never in them - the page shows it to whoever opens their link - only its
 * masked form.
 */

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Notification",
  "Templates",
);

const PAGE_URL: string = `https://oneuptime.test/accounts/enterprise-license/${"a1".repeat(32)}`;
const REQUEST_LINK_URL: string =
  "https://oneuptime.test/accounts/enterprise-license";

// As LicenseCustomerEmails.getLicenseVars and getPageVars write them, for a contact.
const CONTACT_VARS: Record<string, string> = {
  companyName: "Acme Inc",
  licenseKey: "abcd••••wxyz",
  expiresAt: "Sep 1, 2027",
  licenseType: "Production",
  userLimit: "100 users",
  linkValidDays: "14",
  requestLinkUrl: REQUEST_LINK_URL,
  licensePageUrl: PAGE_URL,
  recipientReason:
    "You are receiving this email because you are a contact for this OneUptime Enterprise license.",
  homeURL: "https://oneuptime.test",
};

const render: (
  templateType: EmailTemplateType,
  vars: Record<string, string>,
) => string = (
  templateType: EmailTemplateType,
  vars: Record<string, string>,
): string => {
  return visibleText(
    Handlebars.compile(
      fs.readFileSync(Path.resolve(TEMPLATES_DIR, templateType), "utf8"),
    )(vars),
  );
};

const renderHtml: (
  templateType: EmailTemplateType,
  vars: Record<string, string>,
) => string = (
  templateType: EmailTemplateType,
  vars: Record<string, string>,
): string => {
  return Handlebars.compile(
    fs.readFileSync(Path.resolve(TEMPLATES_DIR, templateType), "utf8"),
  )(vars);
};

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

describe("the license email", () => {
  test("says the license is ready, and what it is", () => {
    const text: string = render(
      EmailTemplateType.EnterpriseLicenseReady,
      CONTACT_VARS,
    );

    expect(text).toContain("Your OneUptime Enterprise license is ready");
    expect(text).toContain(
      "Your OneUptime Enterprise license for Acme Inc is ready. Open your license page to see your license key and how to apply it to your OneUptime installation.",
    );

    for (const value of [
      "Acme Inc",
      "Production",
      "100 users",
      "Sep 1, 2027",
    ]) {
      expect({ value, shown: text.includes(value) }).toEqual({
        value,
        shown: true,
      });
    }
  });

  test("links to the contact's own license page, as a button and as text to copy", () => {
    const html: string = renderHtml(
      EmailTemplateType.EnterpriseLicenseReady,
      CONTACT_VARS,
    );

    expect(html).toContain(`href="${PAGE_URL}"`);
    expect(
      render(EmailTemplateType.EnterpriseLicenseReady, CONTACT_VARS),
    ).toContain(PAGE_URL);
  });

  test("says the link is theirs alone, for how long, and where to get a new one", () => {
    expect(
      render(EmailTemplateType.EnterpriseLicenseReady, CONTACT_VARS),
    ).toContain(
      `This link is yours alone and works for 14 days: whoever has it can see your license key, so please do not forward it. For a new link, enter your email address at ${REQUEST_LINK_URL}.`,
    );
  });

  test("shows no license key, not even masked: the page shows it", () => {
    const template: string = fs.readFileSync(
      Path.resolve(TEMPLATES_DIR, EmailTemplateType.EnterpriseLicenseReady),
      "utf8",
    );

    expect(template).not.toContain("licenseKey");
  });

  test("says who it is for", () => {
    expect(
      render(EmailTemplateType.EnterpriseLicenseReady, CONTACT_VARS),
    ).toContain(CONTACT_VARS["recipientReason"]);
  });
});

describe("the renewal email", () => {
  test("to a contact: the new expiry, what each kind of installation does, and their link", () => {
    const text: string = render(
      EmailTemplateType.EnterpriseLicenseRenewed,
      CONTACT_VARS,
    );

    expect(text).toContain(
      "Your OneUptime Enterprise license for Acme Inc now runs until Sep 1, 2027. Thank you for renewing.",
    );
    expect(text).toContain(
      "Installations activated online with the license key pick up the new expiry by themselves within a day. To pick it up now, click Refresh license on Admin Dashboard > Settings > License.",
    );
    expect(text).toContain(
      "Installations activated offline with a license token need a new token: the token holds the expiry date.",
    );
    expect(text).toContain(
      "This link is yours alone and works for 14 days. Whoever has it can see your license key, so please do not forward it.",
    );
    expect(
      renderHtml(EmailTemplateType.EnterpriseLicenseRenewed, CONTACT_VARS),
    ).toContain(`href="${PAGE_URL}"`);
  });

  test("to a master admin: no link, and who has the page", () => {
    const vars: Record<string, string> = { ...CONTACT_VARS };
    delete vars["licensePageUrl"];
    vars["recipientReason"] =
      "You are receiving this email because you are a master admin of a OneUptime installation that uses this license.";

    const text: string = render(
      EmailTemplateType.EnterpriseLicenseRenewed,
      vars,
    );

    expect(text).toContain(
      "Your license page is open to the license's contacts at your company, who were sent a link to it.",
    );
    expect(text).not.toContain("This link is yours alone");
    expect(text).not.toContain("/accounts/enterprise-license/");
    expect(text).toContain("abcd••••wxyz");
  });
});

describe("the license page link email", () => {
  const REQUEST_VARS: Record<string, string> = {
    ...CONTACT_VARS,
    requestedAt: "Sep 2, 2026, 12:00 PM UTC",
    requestIpAddress: "203.0.113.7",
    requestLocation: "Berlin, Germany",
    requestDevice: "Firefox on Linux",
  };

  test("holds the link that was asked for, and for how long it works", () => {
    const text: string = render(
      EmailTemplateType.EnterpriseLicensePageLink,
      REQUEST_VARS,
    );

    expect(text).toContain(
      "Here is the link you asked for, to the OneUptime Enterprise license page for Acme Inc.",
    );
    expect(text).toContain(PAGE_URL);
    expect(text).toContain(
      "The link works for 14 days. Whoever has it can see your license key, so please do not forward it.",
    );
  });

  test("says when and from where it was asked for, and that it can be ignored", () => {
    const text: string = render(
      EmailTemplateType.EnterpriseLicensePageLink,
      REQUEST_VARS,
    );

    for (const value of [
      "Sep 2, 2026, 12:00 PM UTC",
      "203.0.113.7",
      "Berlin, Germany",
      "Firefox on Linux",
    ]) {
      expect({ value, shown: text.includes(value) }).toEqual({
        value,
        shown: true,
      });
    }

    expect(text).toContain(
      "If you didn't ask for this link, you can safely ignore this email.",
    );
  });
});

describe("the expiry reminder and the user limit email", () => {
  test("link a contact to their license page", () => {
    for (const templateType of [
      EmailTemplateType.EnterpriseLicenseExpiryReminder,
      EmailTemplateType.EnterpriseLicenseUserLimitBreach,
    ]) {
      expect({
        templateType,
        linked: renderHtml(templateType, {
          ...CONTACT_VARS,
          emailTitle: "Your OneUptime Enterprise license expires in 14 days",
          expiryStatus: "Expires in 14 days",
          expiryStatusMessage:
            "Your OneUptime Enterprise license expires in 14 days.",
          currentUserCount: "120",
          usersOverLimit: "20",
          instanceCount: "2",
        }).includes(`href="${PAGE_URL}"`),
      }).toEqual({ templateType, linked: true });
    }
  });

  test("show a master admin and OneUptime's copy no button", () => {
    const vars: Record<string, string> = {
      ...CONTACT_VARS,
      emailTitle: "Your OneUptime Enterprise license expires in 14 days",
      expiryStatus: "Expires in 14 days",
      expiryStatusMessage:
        "Your OneUptime Enterprise license expires in 14 days.",
      currentUserCount: "120",
      usersOverLimit: "20",
      instanceCount: "2",
    };
    delete vars["licensePageUrl"];

    for (const templateType of [
      EmailTemplateType.EnterpriseLicenseExpiryReminder,
      EmailTemplateType.EnterpriseLicenseUserLimitBreach,
    ]) {
      expect({
        templateType,
        text: render(templateType, vars).includes("View Your License"),
      }).toEqual({ templateType, text: false });
    }
  });

  test("the user limit email says how often it comes", () => {
    expect(
      render(EmailTemplateType.EnterpriseLicenseUserLimitBreach, {
        ...CONTACT_VARS,
        currentUserCount: "120",
        usersOverLimit: "20",
        instanceCount: "2",
      }),
    ).toContain(
      "This email is sent at most once a week while the license is over its user limit.",
    );
  });
});
