import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import { ADMIN_DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * The admin dashboard's one-switch settings save the moment they are
 * flipped: Settings > Authentication's Sign Up and Project Creation,
 * Settings > Single Sign-On's Require SSO to Sign In (it was on
 * Authentication, between the two), a user's Master Admin and a project's
 * Customer Support Access. Each was a card whose Edit dialog held the one switch; each is
 * the shared ModelSwitchCard now, saving through AdminModelAPI (the client
 * that sends no project headers), and the ones that can lock people out or
 * grant full access ask first.
 *
 * Their behaviour is rendered in Common/Tests/App/AdminDashboard
 * (AdminSettingsSwitches, AdminRequireSsoEveryEdition,
 * AdminRequireSsoCardLocales). This holds the wiring - which client,
 * which column, which way round - and the locale files: the admin
 * dashboard has no extraction tooling, so every key these pages ask for is
 * checked in all 17 languages here, and the keys the Edit dialogs used are
 * checked gone.
 */

const ADMIN_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "AdminDashboard",
  "src",
);

const LOCALES_DIR: string = path.join(ADMIN_SRC, "Locales");

const OTHER_LOCALES: Array<string> = [...ADMIN_DASHBOARD_LANGUAGES];

const ALL_LOCALES: Array<string> = ["en", ...OTHER_LOCALES];

type Locale = Record<string, unknown>;

// Comments dropped, whitespace collapsed.
function readCode(relative: string): string {
  return fs
    .readFileSync(path.join(ADMIN_SRC, relative), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/.*$/gm, "$1")
    .replace(/\s+/g, " ");
}

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

function nested(locale: Locale, key: string): unknown {
  let node: unknown = locale;

  for (const part of key.split(".")) {
    if (!node || typeof node !== "object") {
      return undefined;
    }

    node = (node as Record<string, unknown>)[part];
  }

  return node;
}

// Every t("pages.<block>.<key>") a source asks for, in source order.
function keysAskedFor(code: string, block: string): Array<string> {
  const pattern: RegExp = new RegExp(
    `\\bt\\(\\s*"(pages\\.${escapeRegExp(block)}\\.[A-Za-z0-9_]+)"`,
    "g",
  );

  const keys: Array<string> = [];
  let match: RegExpExecArray | null = pattern.exec(code);

  while (match !== null) {
    if (!keys.includes(match[1] as string)) {
      keys.push(match[1] as string);
    }

    match = pattern.exec(code);
  }

  return keys;
}

const AUTHENTICATION: string = readCode(
  "Pages/Settings/Authentication/Index.tsx",
);
// A card of its own, drawn off OneUptime Cloud (#9744).
const INVITE_SUGGESTIONS: string = readCode(
  "Pages/Settings/Authentication/InviteSuggestionsCard.tsx",
);
// Another, for people who join without an invitation (#14611).
const JOIN_WITHOUT_INVITATION: string = readCode(
  "Pages/Settings/Authentication/JoinWithoutInvitationCard.tsx",
);
// Two-factor authentication required of every master admin (#13125).
const MASTER_ADMIN_TWO_FACTOR: string = readCode(
  "Pages/Settings/Authentication/MasterAdminTwoFactorCard.tsx",
);
const SINGLE_SIGN_ON: string = readCode("Pages/Settings/SSO/Index.tsx");
const USER_SETTINGS: string = readCode("Pages/Users/View/Settings.tsx");
const PROJECT_SUPPORT: string = readCode("Pages/Projects/View/Support.tsx");

describe("Settings > Authentication", () => {
  test("is three switch cards on the one GlobalConfig row, through the admin API, and no Edit dialog, with the cards of their own", () => {
    expect(
      AUTHENTICATION.split("<ModelSwitchCard<GlobalConfig>").length - 1,
    ).toBe(3);
    expect(AUTHENTICATION.split("modelAPI={AdminModelAPI}").length - 1).toBe(3);
    expect(AUTHENTICATION.split("modelId={globalConfigId}").length - 1).toBe(3);
    expect(AUTHENTICATION.split("<InviteSuggestionsCard />").length - 1).toBe(
      1,
    );
    expect(
      INVITE_SUGGESTIONS.split("<ModelSwitchCard<GlobalConfig>").length - 1,
    ).toBe(1);
    expect(INVITE_SUGGESTIONS).toContain(
      'modelId={ObjectID.getZeroObjectID()} column="suggestServerAccountsWhenInviting" modelAPI={AdminModelAPI}',
    );
    expect(
      AUTHENTICATION.split("<JoinWithoutInvitationCard />").length - 1,
    ).toBe(1);
    expect(
      JOIN_WITHOUT_INVITATION.split("<ModelSwitchCard<GlobalConfig>").length -
        1,
    ).toBe(1);
    expect(JOIN_WITHOUT_INVITATION).toContain(
      'modelId={ObjectID.getZeroObjectID()} column="addTeamMembersWithoutInvitation" modelAPI={AdminModelAPI}',
    );
    expect(
      AUTHENTICATION.split("<MasterAdminTwoFactorCard />").length - 1,
    ).toBe(1);
    expect(
      MASTER_ADMIN_TWO_FACTOR.split("<ModelSwitchCard<GlobalConfig>").length -
        1,
    ).toBe(1);
    expect(MASTER_ADMIN_TWO_FACTOR).toContain(
      'modelId={ObjectID.getZeroObjectID()} column="requireTwoFactorAuthForMasterAdmins" modelAPI={AdminModelAPI}',
    );
    expect(AUTHENTICATION).toContain(
      "const globalConfigId: ObjectID = ObjectID.getZeroObjectID();",
    );
    expect(AUTHENTICATION).not.toContain("CardModelDetail");
    expect(AUTHENTICATION).not.toContain("editButtonText");
  });

  test("sign up, sign-in links and project creation read on = people can, over the disable columns", () => {
    expect(AUTHENTICATION).toContain(
      'column="disableSignup" isInverted={true}',
    );
    expect(AUTHENTICATION).toContain(
      'column="disableMagicLinkLogin" isInverted={true}',
    );
    expect(AUTHENTICATION).toContain(
      'column="disableUserProjectCreation" isInverted={true}',
    );
  });

  test("in the order sign up, sign-in links, master admins' two-factor authentication, project creation, invite suggestions, adding people to teams; Require SSO is not here", () => {
    const signUp: number = AUTHENTICATION.indexOf('column="disableSignup"');
    const signInLinks: number = AUTHENTICATION.indexOf(
      'column="disableMagicLinkLogin"',
    );
    const masterAdminTwoFactor: number = AUTHENTICATION.indexOf(
      "<MasterAdminTwoFactorCard />",
    );
    const projects: number = AUTHENTICATION.indexOf(
      'column="disableUserProjectCreation"',
    );
    const inviteSuggestions: number = AUTHENTICATION.indexOf(
      "<InviteSuggestionsCard />",
    );

    const joinWithoutInvitation: number = AUTHENTICATION.indexOf(
      "<JoinWithoutInvitationCard />",
    );

    expect(signUp).toBeGreaterThan(-1);
    expect(signUp).toBeLessThan(signInLinks);
    expect(signInLinks).toBeLessThan(masterAdminTwoFactor);
    expect(masterAdminTwoFactor).toBeLessThan(projects);
    expect(projects).toBeLessThan(inviteSuggestions);
    expect(inviteSuggestions).toBeLessThan(joinWithoutInvitation);
    expect(AUTHENTICATION).not.toContain('column="requireSsoForLogin"');
    // None of the page's own asks; the cards of their own do (below).
    expect(AUTHENTICATION).not.toContain("getConfirmation=");
  });

  /*
   * #9744: on = suggest every account, over a column that says so (not a
   * disable column), asked before it turns on, and drawn only off
   * OneUptime Cloud, where the server never applies it.
   */
  test("Invite Suggestions reads on = suggest every account, asks before it turns on, and is not drawn on Cloud", () => {
    expect(INVITE_SUGGESTIONS).toMatch(
      /column="suggestServerAccountsWhenInviting" (?!isInverted)/,
    );
    expect(INVITE_SUGGESTIONS).toContain(
      "getConfirmation={getInviteSuggestionsSwitchConfirmation}",
    );
    expect(INVITE_SUGGESTIONS).toContain(
      "dataTestId={INVITE_SUGGESTIONS_SWITCH_TEST_ID}",
    );
    expect(INVITE_SUGGESTIONS).toContain(
      "if (BILLING_ENABLED) { return <></>; }",
    );

    const copy: string = readCode(
      "Pages/Settings/Authentication/AuthenticationSwitchesCopy.ts",
    );

    expect(copy).toContain(
      "return isTurningOn ? TURN_ON_INVITE_SUGGESTIONS_CONFIRMATION : undefined;",
    );
  });

  /*
   * #14611: on = people join at once, over a column that says so (not a
   * disable column), asked before it turns on, and drawn only off OneUptime
   * Cloud, where the server refuses it. Once saved, the forms that add
   * people ask the server again, so they say what is now true.
   */
  test("Adding People to Teams reads on = without an invitation, asks before it turns on, and is not drawn on Cloud", () => {
    expect(JOIN_WITHOUT_INVITATION).toMatch(
      /column="addTeamMembersWithoutInvitation" (?!isInverted)/,
    );
    expect(JOIN_WITHOUT_INVITATION).toContain(
      "getConfirmation={getJoinWithoutInvitationSwitchConfirmation}",
    );
    expect(JOIN_WITHOUT_INVITATION).toContain(
      "dataTestId={JOIN_WITHOUT_INVITATION_SWITCH_TEST_ID}",
    );
    expect(JOIN_WITHOUT_INVITATION).toContain(
      "if (BILLING_ENABLED) { return <></>; }",
    );
    expect(JOIN_WITHOUT_INVITATION).toContain("GlobalConfigUtil.clearCache();");
    expect(
      readCode("Pages/Settings/Authentication/AuthenticationSwitchesCopy.ts"),
    ).toContain(
      "return isTurningOn ? TURN_ON_JOIN_WITHOUT_INVITATION_CONFIRMATION : undefined;",
    );
  });

  /*
   * #13125: on = required of every master admin, over a column that says
   * so (not a disable column), asked before it turns on - master admins
   * without it are signed out then - and drawn in every edition.
   */
  test("two-factor authentication for master admins reads on = required, asks before it turns on, and is drawn everywhere", () => {
    expect(MASTER_ADMIN_TWO_FACTOR).toMatch(
      /column="requireTwoFactorAuthForMasterAdmins" (?!isInverted)/,
    );
    expect(MASTER_ADMIN_TWO_FACTOR).toContain(
      "getConfirmation={getMasterAdminTwoFactorSwitchConfirmation}",
    );
    expect(MASTER_ADMIN_TWO_FACTOR).toContain(
      "dataTestId={MASTER_ADMIN_TWO_FACTOR_SWITCH_TEST_ID}",
    );
    expect(MASTER_ADMIN_TWO_FACTOR).not.toContain("BILLING_ENABLED");

    const copy: string = readCode(
      "Pages/Settings/Authentication/AuthenticationSwitchesCopy.ts",
    );

    expect(copy).toContain(
      "return isTurningOn ? TURN_ON_MASTER_ADMIN_TWO_FACTOR_CONFIRMATION : undefined;",
    );
  });

  // Sign Up reads whether the server requires SSO, to say that nobody signs up then.
  test("Sign Up reads requireSsoForLogin with its own column, and says so only while it is on", () => {
    expect(AUTHENTICATION).toContain("select={{ requireSsoForLogin: true }}");
    expect(AUTHENTICATION).toContain(
      "if (!item.requireSsoForLogin) { return null; }",
    );
    expect(AUTHENTICATION).toContain(
      "translator.translateText(SIGN_UP_WHILE_SSO_REQUIRED)",
    );
  });

  // So does Sign-In Links: the sign-in page offers SSO alone then.
  test("Sign-In Links reads requireSsoForLogin with its own column, and says so only while it is on", () => {
    expect(
      AUTHENTICATION.split("select={{ requireSsoForLogin: true }}").length - 1,
    ).toBe(2);
    expect(
      AUTHENTICATION.split("if (!item.requireSsoForLogin) { return null; }")
        .length - 1,
    ).toBe(2);
    expect(AUTHENTICATION).toContain(
      't("pages.settings.authentication.magicLinkWhileSsoRequired")',
    );
  });
});

describe("Settings > Single Sign-On", () => {
  test("Require SSO to Sign In is one switch card on the GlobalConfig row, through the admin API", () => {
    expect(
      SINGLE_SIGN_ON.split("<ModelSwitchCard<GlobalConfig>").length - 1,
    ).toBe(1);
    expect(SINGLE_SIGN_ON).toContain(
      "const globalConfigId: ObjectID = ObjectID.getZeroObjectID();",
    );
    expect(SINGLE_SIGN_ON).toContain(
      'modelId={globalConfigId} column="requireSsoForLogin" modelAPI={AdminModelAPI}',
    );
    expect(SINGLE_SIGN_ON).toMatch(
      /column="requireSsoForLogin" (?!isInverted)/,
    );
    expect(SINGLE_SIGN_ON).not.toContain("CardModelDetail");
    expect(SINGLE_SIGN_ON).not.toContain("editButtonText");
  });

  test("only requiring SSO asks, as a danger, and only before it turns on", () => {
    expect(SINGLE_SIGN_ON.split("getConfirmation=").length - 1).toBe(1);
    expect(SINGLE_SIGN_ON).toContain(
      "getConfirmation={getRequireSsoConfirmation}",
    );
    expect(SINGLE_SIGN_ON).toContain("if (!isTurningOn) { return undefined; }");
    expect(SINGLE_SIGN_ON).toContain(
      "submitButtonType: ButtonStyleType.DANGER",
    );
  });

  test("the providers' tables and the switch all save through the admin API", () => {
    expect(SINGLE_SIGN_ON.split("modelAPI={AdminModelAPI}").length - 1).toBe(3);
  });
});

describe("a user's Settings: Master Admin", () => {
  test("is a switch card on isMasterAdmin, through the admin API, and no Edit dialog", () => {
    expect(USER_SETTINGS).toContain("<ModelSwitchCard<User>");
    expect(USER_SETTINGS).toContain('column="isMasterAdmin"');
    expect(USER_SETTINGS.split("modelAPI={AdminModelAPI}").length - 1).toBe(2);
    expect(USER_SETTINGS).not.toContain("CardModelDetail");
    expect(USER_SETTINGS).not.toContain("masterAdminEditButton");
  });

  test("asks both ways, and knows when the account is the signed-in admin's own", () => {
    expect(USER_SETTINGS).toContain(
      "const isOwnAccount: boolean = UserUtil.getUserId().toString() === modelId.toString();",
    );
    expect(USER_SETTINGS).toContain(
      "getConfirmation={(isTurningOn: boolean): ModelSwitchConfirmation => { return getMasterAdminConfirmation({ isTurningOn: isTurningOn, isOwnAccount: isOwnAccount,",
    );
    // Only removing your own access is a danger.
    expect(USER_SETTINGS.split("ButtonStyleType.DANGER").length - 1).toBe(1);
    expect(USER_SETTINGS).toMatch(
      /if \(data\.isOwnAccount\) \{ return \{[^}]*submitButtonType: ButtonStyleType\.DANGER/,
    );
  });
});

describe("a project's Support", () => {
  test("has no banner of its own: the consent warning is the switch's dialog", () => {
    expect(PROJECT_SUPPORT).not.toContain("AlertType.WARNING");
    expect(PROJECT_SUPPORT).toContain(
      'description: t("pages.projectSupport.consentWarning")',
    );
  });
});

describe("the locale keys these pages ask for", () => {
  const asked: Array<string> = [
    ...keysAskedFor(AUTHENTICATION, "settings.authentication"),
    ...keysAskedFor(INVITE_SUGGESTIONS, "settings.authentication"),
    ...keysAskedFor(JOIN_WITHOUT_INVITATION, "settings.authentication"),
    ...keysAskedFor(MASTER_ADMIN_TWO_FACTOR, "settings.authentication"),
    ...keysAskedFor(USER_SETTINGS, "userView"),
    ...keysAskedFor(PROJECT_SUPPORT, "projectSupport"),
  ];

  // The keys this change added, which every language translates.
  const added: Array<string> = [
    "pages.settings.authentication.signUpCardTitle",
    "pages.settings.authentication.signUpCardDescription",
    "pages.settings.authentication.signUpSwitchTitle",
    "pages.settings.authentication.signUpSwitchOnDescription",
    "pages.settings.authentication.signUpSwitchOffDescription",
    "pages.settings.authentication.projectCreationSwitchTitle",
    "pages.settings.authentication.projectCreationSwitchOnDescription",
    "pages.settings.authentication.projectCreationSwitchOffDescription",
    "pages.settings.authentication.inviteSuggestionsCardTitle",
    "pages.settings.authentication.inviteSuggestionsCardDescription",
    "pages.settings.authentication.inviteSuggestionsSwitchTitle",
    "pages.settings.authentication.inviteSuggestionsSwitchOnDescription",
    "pages.settings.authentication.inviteSuggestionsSwitchOffDescription",
    "pages.settings.authentication.joinWithoutInvitationCardTitle",
    "pages.settings.authentication.joinWithoutInvitationCardDescription",
    "pages.settings.authentication.joinWithoutInvitationSwitchTitle",
    "pages.settings.authentication.joinWithoutInvitationSwitchOnDescription",
    "pages.settings.authentication.joinWithoutInvitationSwitchOffDescription",
    "pages.settings.authentication.masterAdminTwoFactorCardTitle",
    "pages.settings.authentication.masterAdminTwoFactorCardDescription",
    "pages.settings.authentication.masterAdminTwoFactorSwitchTitle",
    "pages.settings.authentication.masterAdminTwoFactorSwitchOnDescription",
    "pages.settings.authentication.masterAdminTwoFactorSwitchOffDescription",
    "pages.userView.masterAdminSwitchTitle",
    "pages.userView.masterAdminSwitchOnDescription",
    "pages.userView.masterAdminSwitchOffDescription",
    "pages.userView.masterAdminGrantConfirmTitle",
    "pages.userView.masterAdminGrantConfirmDescription",
    "pages.userView.masterAdminGrantConfirmButton",
    "pages.userView.masterAdminRevokeConfirmTitle",
    "pages.userView.masterAdminRevokeConfirmDescription",
    "pages.userView.masterAdminRevokeConfirmButton",
    "pages.userView.masterAdminRevokeOwnConfirmTitle",
    "pages.userView.masterAdminRevokeOwnConfirmDescription",
    "pages.userView.masterAdminRevokeOwnConfirmButton",
    "pages.projectSupport.allowConfirmTitle",
    "pages.projectSupport.allowConfirmButton",
  ];

  test("are really read from the pages", () => {
    // A typo'd pattern above would otherwise check nothing.
    expect(asked.length).toBeGreaterThan(25);

    for (const key of added) {
      expect({ key, asked: asked.includes(key) }).toEqual({
        key,
        asked: true,
      });
    }
  });

  test.each(ALL_LOCALES)(
    "%s has every one, with no placeholder",
    (locale: string) => {
      const entries: Locale = readLocale(locale);

      for (const key of asked) {
        const value: unknown = nested(entries, key);

        expect({ key, type: typeof value }).toEqual({ key, type: "string" });
        expect({ key, empty: (value as string).trim() === "" }).toEqual({
          key,
          empty: false,
        });
        expect({ key, placeholder: (value as string).includes("{{") }).toEqual({
          key,
          placeholder: false,
        });
      }
    },
  );

  test.each(OTHER_LOCALES)("%s translates the added ones", (locale: string) => {
    const english: Locale = readLocale("en");
    const entries: Locale = readLocale(locale);

    for (const key of added) {
      expect({
        key,
        translated: nested(entries, key) !== nested(english, key),
      }).toEqual({ key, translated: true });
    }
  });

  test("every language keeps the blocks' keys in English's order", () => {
    const english: Locale = readLocale("en");

    for (const block of [
      "pages.settings.authentication",
      "pages.userView",
      "pages.projectSupport",
    ]) {
      const order: Array<string> = Object.keys(
        nested(english, block) as Record<string, unknown>,
      );

      for (const locale of OTHER_LOCALES) {
        expect({
          locale,
          block,
          order: Object.keys(
            nested(readLocale(locale), block) as Record<string, unknown>,
          ),
        }).toEqual({ locale, block, order });
      }
    }
  });

  test("the support switch is named as the customer's own is", () => {
    expect(nested(readLocale("en"), "pages.projectSupport.fieldLabel")).toBe(
      "Let OneUptime support access this project",
    );
  });
});

describe("what the Edit dialogs used is gone", () => {
  const retiredNested: Array<string> = [
    "pages.settings.authentication.authCardTitle",
    "pages.settings.authentication.authCardDescription",
    "pages.settings.authentication.authEditButton",
    "pages.settings.authentication.projectCreationEditButton",
    "pages.userView.masterAdminEditButton",
    "pages.projectSupport.editButton",
  ];

  const retiredFlat: Array<string> = [
    "Should we disable sign up of new users to OneUptime?",
    "Restrict Project Creation to Admins Only",
    "When enabled, only master admin users can create new projects.",
    "Enable to give this user full access to the entire platform.",
  ];

  /*
   * The Edit dialog's title for a user's Master Admin switch. The locales
   * keep the words since #10676: a record's created and modified lines
   * (DetailRecordLine, #10423) name a change the master admin made "Master
   * Admin", in the Admin Dashboard's language. The settings pages still
   * never ask for them.
   */
  const retiredFromPages: Array<string> = ["Master Admin"];

  test.each(ALL_LOCALES)("%s has none of their keys", (locale: string) => {
    const entries: Locale = readLocale(locale);

    expect(
      retiredNested.filter((key: string): boolean => {
        return nested(entries, key) !== undefined;
      }),
    ).toEqual([]);
    expect(
      retiredFlat.filter((key: string): boolean => {
        return key in entries;
      }),
    ).toEqual([]);
  });

  test("and no page asks for them", () => {
    for (const code of [
      AUTHENTICATION,
      SINGLE_SIGN_ON,
      USER_SETTINGS,
      PROJECT_SUPPORT,
    ]) {
      for (const key of retiredNested) {
        expect(code).not.toContain(key);
      }

      for (const text of [...retiredFlat, ...retiredFromPages]) {
        expect(code).not.toContain(`"${text}"`);
      }
    }
  });
});

describe("the switch's own words", () => {
  // ModelSwitchRow says these after a flip; the admin dashboard had neither.
  const words: Array<string> = ["Saving…", "Saved"];

  test("English has them as themselves", () => {
    const english: Locale = readLocale("en");

    for (const word of words) {
      expect(english[word]).toBe(word);
    }
  });

  test.each(OTHER_LOCALES)("%s translates them", (locale: string) => {
    const entries: Locale = readLocale(locale);

    for (const word of words) {
      expect({ word, type: typeof entries[word] }).toEqual({
        word,
        type: "string",
      });
      expect({ word, translated: entries[word] !== word }).toEqual({
        word,
        translated: true,
      });
    }
  });
});
