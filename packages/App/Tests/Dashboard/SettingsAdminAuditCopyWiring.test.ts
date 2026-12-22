import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The smaller fixes of the settings / admin simplicity audit, held as the
 * source writes them (App tests run in plain Node and read no React
 * module; the pages' behaviour is covered against a DOM in Common/Tests):
 *
 *   - copy that said less than it took to read, or said it twice;
 *   - tables that drew the same column twice, or columns that do not tell
 *     one row from another;
 *   - a typo in a field's name;
 *   - a banner that repeated the card under it.
 */

const APP: string = path.join(__dirname, "..", "..", "FeatureSet");
const DASHBOARD: string = path.join(APP, "Dashboard", "src");
const ADMIN: string = path.join(APP, "AdminDashboard", "src");
const COMMON: string = path.join(__dirname, "..", "..", "..", "Common");

// Source with comments dropped and whitespace collapsed.
function read(...segments: Array<string>): string {
  return fs
    .readFileSync(path.join(...segments), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/.*$/gm, "$1")
    .replace(/\s+/g, " ");
}

function countOf(source: string, needle: string): number {
  return source.split(needle).length - 1;
}

describe("Project Settings > Domains", () => {
  const page: string = read(DASHBOARD, "Pages", "Settings", "Domains.tsx");

  test("adds a domain you own, rather than creating one", () => {
    expect(page).toContain('createVerb="Add"');
  });

  test("says what the domains are for, and what to do once one is added", () => {
    expect(page).toContain(
      '"Domains you own. Verify one with a TXT record to use it for a status page or dashboard address."',
    );
    expect(page).toContain(
      '"A domain you own. Once it is added, verify it from its row."',
    );
    expect(page).not.toContain("Please list the domains you own here");
  });
});

describe("Project Settings > Labels", () => {
  const page: string = read(DASHBOARD, "Pages", "Settings", "Labels.tsx");

  test("says what labels are for, in a line", () => {
    expect(page).toContain(
      '"Group resources with labels. A team\'s permission can be limited to the resources with certain labels."',
    );
    expect(page).not.toContain("Labels help you categorize resources");
  });
});

describe("the welcome page of someone who may not create a project", () => {
  const page: string = read(DASHBOARD, "Pages", "Onboarding", "Welcome.tsx");

  test("says what to do, not that something is restricted", () => {
    expect(page).toContain('title={"Ask to join a project"}');
    expect(page).toContain(
      '"Only admins can create projects on this server. Ask your server admin to add you to one."',
    );
    expect(page).not.toContain("Project creation restricted");
  });
});

describe("Users > Invite User", () => {
  const page: string = read(DASHBOARD, "Pages", "Users", "Index.tsx");
  // The Name row's words, which every invite form shares (#9745).
  const inviteeName: string = read(COMMON, "UI", "Utils", "InviteeName.ts");

  test("asks a newcomer's name in a line", () => {
    /*
     * The form no longer learns whether the address has an account
     * (#9745), so the line says what the name is for without saying so.
     */
    expect(page).toContain("description: INVITEE_NAME_DESCRIPTION,");
    expect(inviteeName).toContain(
      '"If they have no OneUptime account yet, it is set up with this name."',
    );
    expect(page).not.toContain("we will use it to set up their new account");
  });
});

describe("Project Settings > Danger Zone", () => {
  const page: string = read(DASHBOARD, "Pages", "Settings", "DangerZone.tsx");

  test("draws no red banner repeating the Delete Project card", () => {
    expect(page).not.toContain('strongTitle="DANGER ZONE"');
    expect(page).not.toContain("there is no way to recover");
  });
});

describe("Project Settings > Usage History", () => {
  const page: string = read(DASHBOARD, "Pages", "Settings", "UsageHistory.tsx");

  test("draws Data Ingested once", () => {
    expect(countOf(page, 'title: "Data Ingested (in GB)"')).toBe(1);
    expect(countOf(page, "dataIngestedInGB: true")).toBe(1);
    expect(countOf(page, 'title: "Data Retention (in Days)"')).toBe(1);
  });
});

describe("Project Settings > Custom SMTP", () => {
  const table: string = read(
    DASHBOARD,
    "Components",
    "CustomSMTP",
    "CustomSMTPTable.tsx",
  );

  /*
   * A config sends through an SMTP server or through a provider's own API
   * (Amazon SES, SendGrid, Mailgun, Postmark, Resend) or Microsoft Graph,
   * picked first in the form.
   */
  test("says what the configs are for, and where a status page picks one", () => {
    expect(table).toContain(
      '"Send this project\'s email through your own mail server, or through Amazon SES, SendGrid, Mailgun, Postmark, Resend or Microsoft Graph. A status page picks one under Subscriber Settings."',
    );
    expect(table).not.toContain(
      "If you need OneUptime to send emails through your SMTP Server",
    );
  });

  test("tells configs apart by name, what they send through and sender: the rest is in the Edit dialog", () => {
    const columns: string = table.slice(table.indexOf("columns={["));

    expect(columns).toContain('title: "Name"');
    /*
     * An SMTP server's host, or the provider and where it sends from
     * (EmailProviderSummary).
     */
    expect(columns).toContain('title: "Sends Through"');
    expect(columns).toContain("<EmailProviderSummary config={item} />");
    expect(columns).toContain('title: "From Email"');
    expect(columns).not.toContain('title: "Server Host"');
    expect(columns).not.toContain('title: "Auth Type"');
    expect(columns).not.toContain('title: "Transport"');
    expect(columns).not.toContain('title: "Description"');
  });
});

describe("Project Settings > Call and SMS", () => {
  const table: string = read(
    DASHBOARD,
    "Components",
    "CallSMS",
    "CallSMSConfigTable.tsx",
  );

  test("names the secondary numbers field without the typo", () => {
    expect(table).not.toContain("Twilio Secondary Primary Phone Numbers");
    expect(table).toContain('title: "Twilio Secondary Phone Numbers"');
  });

  /*
   * The description's example holds for every answer to Use This Account
   * For: "Twilio account for SMS and calls" read as a contradiction under
   * SMS only.
   */
  test("its examples are a Twilio account, not a CallSMS server hosted on AWS", () => {
    expect(table).toContain('placeholder: "Company Twilio Account"');
    expect(table).toContain('placeholder: "Twilio account for on-call alerts"');
    expect(table).not.toContain("Twilio account for SMS and calls");
    expect(table).not.toContain("CallSMS Server");
    expect(table).not.toContain("hosted on AWS");
  });

  /*
   * What a config is used for (Calls and SMS, SMS only or Calls only), the
   * numbers it sends from: its primary number, and its SMS number beside
   * it when SMS have their own (TwilioConfigPhoneNumbers). The account
   * comes last and starts hidden: a SID is the widest value in the row, and
   * beside the side menu it was cut short under the row's actions. The
   * voice calls speak with is one switch away too (#10948).
   */
  test("tells configs apart by name, use, numbers and default, with the account last and hidden", () => {
    const columns: string = table.slice(table.indexOf("columns={["));

    expect(
      [...columns.matchAll(/title: "([^"]+)", type: FieldType/g)].map(
        (match: RegExpMatchArray): string => {
          return match[1] as string;
        },
      ),
    ).toEqual([
      "Name",
      "Provider",
      "Used For",
      "Phone Numbers",
      "Project Default",
      // Whether messages through it go out (#12937).
      "Status",
      "Twilio Account SID",
    ]);

    expect(
      columns.slice(columns.indexOf('title: "Twilio Account SID"')),
    ).toContain("isHiddenByDefault: true");

    /*
     * The voice its calls speak with (#10948) starts hidden too, before the
     * account: most configs keep the account's default voice.
     */
    const voiceAt: number = columns.indexOf("twilioCallVoice: true");
    const accountAt: number = columns.indexOf('title: "Twilio Account SID"');

    expect(voiceAt).toBeGreaterThan(-1);
    expect(voiceAt).toBeLessThan(accountAt);
    expect(columns.slice(voiceAt, accountAt)).toContain(
      "isHiddenByDefault: true",
    );
    expect(countOf(columns, "isHiddenByDefault: true")).toBe(2);
  });
});

describe("an API key's expiry", () => {
  test("says what it does, on the key's page", () => {
    expect(read(DASHBOARD, "Pages", "Settings", "APIKeyView.tsx")).toContain(
      'description: "The key stops working on this date."',
    );
  });
});

describe("Admin Dashboard", () => {
  test("Settings > API Key says what the master key reaches, and what turning it off does", () => {
    /*
     * The page is the master key's card, and its words are MasterApiKeyCopy's
     * (#7901): the card says what the key reaches, and the switch what
     * turning it off does.
     */
    const page: string = read(
      ADMIN,
      "Pages",
      "Settings",
      "APIKey",
      "Index.tsx",
    );
    const card: string = read(
      ADMIN,
      "Pages",
      "Settings",
      "APIKey",
      "MasterApiKeyCard.tsx",
    );
    const copy: string = read(
      ADMIN,
      "Pages",
      "Settings",
      "APIKey",
      "MasterApiKeyCopy.ts",
    );

    expect(page).toContain("<MasterApiKeyCard");
    expect(card).toContain("description={MasterApiKeyCopy.cardDescription}");
    expect(card).toContain("getDescription={getMasterApiKeySwitchDescription}");
    expect(copy).toMatch(
      /cardDescription: translationKey\(\s*"Has root access to every project on this server\.",?\s*\)/,
    );
    expect(copy).toMatch(
      /switchOff: translationKey\(\s*"While it is off, every request with the key fails\.",?\s*\)/,
    );
  });

  test("Settings > Email says where OneUptime writes about the server", () => {
    expect(read(ADMIN, "Pages", "Settings", "Email", "Index.tsx")).toContain(
      '"Where OneUptime writes about this server, such as when a probe goes offline."',
    );
  });

  test.each([
    ["GlobalSSO", "Global SSO"],
    ["GlobalOIDC", "Global OIDC"],
  ])(
    "Settings > %s attaches projects, rather than creating them",
    (folder: string, name: string) => {
      const page: string = read(ADMIN, "Pages", "Settings", folder, "View.tsx");

      expect(page).toContain('createVerb="Attach"');
      expect(page).toContain('createFormTitle="Attach a Project"');
      expect(page).toContain('createFormSubmitButtonText="Attach Project"');
      expect(page).not.toContain(`Create ${name} Project`);
      expect(page).toContain(
        '"People who sign in for the first time join this project."',
      );
      expect(page).toContain('"The teams of that project they join."');
    },
  );
});

describe("the Admin Dashboard's locales word what its pages now draw", () => {
  const LOCALES: string = path.join(ADMIN, "Locales");
  const files: Array<string> = fs
    .readdirSync(LOCALES)
    .filter((file: string): boolean => {
      return file.endsWith(".json");
    });

  const STRINGS: Array<string> = [
    "Custom SMTP",
    "Send through your own mail server.",
    "Send through your SendGrid account.",
    "Where OneUptime writes about this server, such as when a probe goes offline.",
    "Has root access to every project on this server.",
    "While it is off, every request with the key fails.",
    "People without an account",
    "Get one on their first sign-in",
    "They join the projects attached to this provider. With none attached, they must be invited first.",
    "Must be invited first",
    "They are turned away until someone invites them to a project.",
    "Where this sign-in counts as SSO",
    "Every project",
    "Projects that require SSO accept a sign-in with this provider.",
    "Attached projects only",
    "Other projects that require SSO turn it away, even for people already signed in.",
    "Attach a Project",
    "Attach Project",
    "People who sign in for the first time join this project.",
    "The teams of that project they join.",
  ];

  test("all eighteen languages", () => {
    expect(files).toHaveLength(18);
    expect(files).toContain("ar.json");
  });

  test.each(files)("%s", (file: string) => {
    const locale: Record<string, unknown> = JSON.parse(
      fs.readFileSync(path.join(LOCALES, file), "utf8"),
    ) as Record<string, unknown>;

    for (const text of STRINGS) {
      const value: unknown = locale[text];

      expect({ text, isText: typeof value === "string" }).toEqual({
        text,
        isText: true,
      });

      if (file === "en.json") {
        expect(value).toBe(text);
      } else {
        // Translated, keeping a sentence a sentence.
        expect({ text, translated: value !== text }).toEqual({
          text,
          translated: true,
        });
      }
    }
  });
});

/*
 * The UI review of the audit: what a page calls its things, said once, in
 * the words of the button that opened a dialog.
 */
describe("Project Settings > SSO names what each card holds", () => {
  const page: string = read(DASHBOARD, "Pages", "Settings", "SSO.tsx");
  const oidc: string = read(
    DASHBOARD,
    "Components",
    "Sso",
    "ProjectOidcProviders.tsx",
  );
  const copy: string = read(
    DASHBOARD,
    "Components",
    "Sso",
    "ProjectSsoCopy.ts",
  );

  test("Add SAML Provider and Add OIDC Provider, not Create SSO and Create OIDC", () => {
    expect(copy).toContain('samlProvider: translationKey("SAML Provider")');
    expect(copy).toContain('samlProviders: translationKey("SAML Providers")');
    expect(copy).toContain('oidcProvider: translationKey("OIDC Provider")');
    expect(copy).toContain('oidcProviders: translationKey("OIDC Providers")');

    for (const [source, singular, plural] of [
      [page, "samlProvider", "samlProviders"],
      [oidc, "oidcProvider", "oidcProviders"],
    ] as Array<[string, string, string]>) {
      expect(source).toContain(`singularName={ProjectSsoCopy.${singular}}`);
      expect(source).toContain(`pluralName={ProjectSsoCopy.${plural}}`);
      expect(source).toContain('createVerb="Add"');
      // The shared empty state: "No SAML providers yet", not a missed search.
      expect(source).not.toContain("noItemsMessage");
      expect(source).not.toContain("configuration found");
      // The teams newcomers join, named as the form names them.
      expect(source).toContain("title: ProjectSsoCopy.teamsColumn");
      expect(source).not.toContain("Add User to Team");
    }
  });

  test("draws the SSO sign-in link once there is a provider to try, in the card's body", () => {
    const card: string = read(
      DASHBOARD,
      "Components",
      "Sso",
      "ProjectSsoSignInLinkCard.tsx",
    );

    expect(page).toContain(
      "const hasProviderToTest: boolean = samlProviderCount + oidcProviderCount > 0;",
    );
    expect(page).toContain("{hasProviderToTest ? ( <ProjectSsoSignInLinkCard");
    expect(page).toContain("isTestLinkShown={hasProviderToTest}");
    expect(oidc).toContain("props.onProviderCountChange?.(totalCount);");
    // The sentence and link are the body: a description is hidden on a phone.
    expect(card).toContain("<Card title={ProjectSsoCopy.signInLinkTitle}>");
    expect(card).not.toContain("description=");
    // It was the Test Single Sign On (SSO) card (#9918).
    expect(copy).toContain(
      'signInLinkTitle: translationKey("SSO Sign-in Link")',
    );
    expect(copy).not.toContain('translationKey("Test Single Sign On (SSO)")');
  });

  test("names each provider's verified domains in a column of their own, after its teams", () => {
    for (const source of [page, oidc]) {
      expect(source).toContain("title: ProjectSsoCopy.domainsColumn");
      expect(source).toContain("<SsoProviderDomainsElement");
      expect(
        source.indexOf("title: ProjectSsoCopy.domainsColumn"),
      ).toBeGreaterThan(source.indexOf("title: ProjectSsoCopy.teamsColumn"));
    }

    expect(copy).toContain('domainsColumn: translationKey("Domains")');
  });
});

describe("a team's and an API key's Add dialogs say what their button said", () => {
  const words: string = read(
    DASHBOARD,
    "Components",
    "Permission",
    "AddPermissionDialogWords.ts",
  );

  test("Add a Role / Add Role, and Add a Permission / Add Permission", () => {
    expect(words).toContain('title: translationKey("Add a Role")');
    expect(words).toContain('submitButtonText: translationKey("Add Role")');
    expect(words).toContain('title: translationKey("Add a Permission")');
    expect(words).toContain(
      'submitButtonText: translationKey("Add Permission")',
    );
  });

  test.each([
    ["Team", "TeamPermissionTable.tsx"],
    ["ApiKey", "ApiKeyPermissionTable.tsx"],
  ])(
    "%s's table names its Add dialog after the button",
    (folder: string, file: string) => {
      const table: string = read(DASHBOARD, "Components", folder, file);

      expect(table).toContain("ADD_PERMISSION_DIALOG_WORDS[");
      expect(table).toContain(
        "createPermissionType === CreatePermissionType.RoleBased",
      );
      expect(table).toMatch(
        /createFormTitle=\{[^}]*createDialogWords\.title\}/,
      );
      expect(table).toMatch(
        /createFormSubmitButtonText=\{[^}]*createDialogWords\.submitButtonText[^}]*\}/,
      );
    },
  );
});

describe("the Admin Dashboard's settings dialogs are titled like their buttons", () => {
  /*
   * Settings > API Key edits no row: its dialog is Reset Key's, below.
   * Settings > WhatsApp and Settings > Telegram edit no row's card either
   * since #13268 and #13173: their own buttons open their own dialogs,
   * read below as the pages draw them now.
   */
  const PAGES: Array<Array<string>> = [
    ["Email", "Index.tsx"],
    ["CallSMS", "Index.tsx"],
    ["DataRetention", "Index.tsx"],
  ];

  const EDIT_BUTTON: RegExp = /editButtonText=\{t\("([^"]+)"\)\}/g;

  test.each(PAGES)("Settings > %s", (folder: string, file: string) => {
    const page: string = read(ADMIN, "Pages", "Settings", folder, file);
    const keys: Array<string> = [...page.matchAll(EDIT_BUTTON)].map(
      (match: RegExpMatchArray): string => {
        return match[1] as string;
      },
    );

    expect(keys.length).toBeGreaterThan(0);

    for (const key of keys) {
      // Never "Edit Global Config", the name of the row it edits.
      expect({
        key,
        titled: page.includes(`editModalTitle={t("${key}")}`),
      }).toEqual({
        key,
        titled: true,
      });
    }
  });

  /*
   * An Edit button of a page's own - a card's, or one in its body - and
   * the dialog it opens (setShow...Modal(true)), read with every run of
   * white space as one. Never "Edit Telegram Config" behind Edit Bot.
   */
  const OWN_EDIT_BUTTON: RegExp =
    /title(?:: |=)"(Edit [^"]+)",?[^<>]*?onClick(?:: |=\{)\(\) => \{[^}]*?\bset(Show\w+Modal)\(true\);/g;

  test.each([["WhatsApp"], ["Telegram"]])(
    "Settings > %s, whose buttons and dialogs are its own",
    (folder: string) => {
      const page: string = read(
        ADMIN,
        "Pages",
        "Settings",
        folder,
        "Index.tsx",
      ).replace(/\s+/g, " ");
      const buttons: Array<{ words: string; dialog: string }> = [
        ...page.matchAll(OWN_EDIT_BUTTON),
      ].map((match: RegExpMatchArray): { words: string; dialog: string } => {
        const shown: string = match[2] as string;

        return {
          words: match[1] as string,
          dialog: shown.charAt(0).toLowerCase() + shown.slice(1),
        };
      });

      expect(buttons.length).toBeGreaterThan(0);

      for (const button of buttons) {
        expect({
          ...button,
          titled: page.includes(
            `{${button.dialog} ? ( <Modal title="${button.words}"`,
          ),
        }).toEqual({ ...button, titled: true });
      }
    },
  );

  /*
   * Settings > API Key makes a key rather than editing a row (#7901): Reset
   * Key asks first, in a dialog named for the key it resets, whose button
   * says Reset Key again.
   */
  test("Settings > APIKey asks before Reset Key, in the button's own words", () => {
    const copy: string = read(
      ADMIN,
      "Pages",
      "Settings",
      "APIKey",
      "MasterApiKeyCopy.ts",
    );

    expect(copy).toContain('resetButton: translationKey("Reset Key")');
    expect(copy).toMatch(
      /resetConfirmation: \{\s*title: translationKey\("Reset Master API Key\?"\),[^}]*submitButtonText: translationKey\("Reset Key"\),/,
    );
  });
});

describe("the Admin Dashboard's Email and API key cards say what they are for", () => {
  test("the master API key's rows do not repeat the card's line", () => {
    const page: string = read(
      ADMIN,
      "Pages",
      "Settings",
      "APIKey",
      "Index.tsx",
    );

    expect(page).not.toContain(
      "This API key has root access to all the resources in all the projects on OneUptime.",
    );
    expect(page).not.toContain("Enable or disable the master API key.");
  });

  test("SendGrid is written as SendGrid", () => {
    const page: string = read(ADMIN, "Pages", "Settings", "Email", "Index.tsx");

    expect(page).toContain('title: "SendGrid API Key"');
    expect(page).not.toContain('title: "Sendgrid API Key"');
  });

  /*
   * #7458: in the dialog's own sentence (getSmtpSignInSentence), which
   * knows that a server given no username or password sends without
   * signing in - not the stored Authentication Type, which read "Username
   * and Password" there.
   */
  test("the SMTP card says its sign-in as the dialog does, in the reader's language", () => {
    const page: string = read(ADMIN, "Pages", "Settings", "Email", "Index.tsx");

    expect(page).toContain("t(getSmtpSignInText(item))");
    expect(page).toContain(
      "getSmtpSignInSentence(item, GLOBAL_SMTP_CONFIG_FORM_COLUMNS)",
    );
    expect(page).not.toContain("getSmtpAuthTypeTitle");
  });
});

describe("Global SSO and Global OIDC draw their test link in the card's body", () => {
  test.each([
    ["GlobalSSO", "global-sso-test-link"],
    ["GlobalOIDC", "global-oidc-test-link"],
  ])("Settings > %s", (folder: string, testId: string) => {
    const page: string = read(ADMIN, "Pages", "Settings", folder, "View.tsx");

    expect(page).toContain(`data-testid="${testId}"`);
    expect(page).not.toMatch(
      /title=\{"Test this (SSO|OIDC) provider"\} description=/,
    );
  });
});
