import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { RESEND_COOLDOWN_SECONDS } from "Common/Server/Utils/ChannelVerification";
import { SERVER_TWILIO_SETTINGS_PAGE } from "Common/Utils/Project/TwilioAccount";
import { getCodeTextTranslator } from "Common/Server/Utils/ServerTranslation";
import { SUPPORTED_DASHBOARD_LANGUAGE_CODES } from "Common/Types/Dashboard/DashboardLanguage";
import { SmsEncoding, countSmsSegments } from "Common/Utils/Sms/SmsSegments";
import {
  VerificationCodeSmsKind,
  getVerificationCodeSms,
} from "Common/Utils/Sms/VerificationCodeSms";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * How a team member's phone number is verified, in the self-hosted Twilio
 * guide, in every docs language.
 *
 * A self-hosted customer with no Twilio account added their number and was
 * told an SMS had been sent; they asked whether Resend had to come before
 * Verify, and whether verifying by SMS covered calls. The guide now answers
 * all three: the code goes out on add and the dialog says when and until
 * when, with a new one at most once a minute; when none can be sent it says
 * why, and a number whose first code cannot be sent is not added; a number
 * verified for SMS is verified for calls, not the other way round.
 *
 * Markdown is not compiled, so these read the pages - and hold the claims to
 * the code they describe.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");

const CONTENT_DIR: string = path.join(REPO_ROOT, "App/FeatureSet/Docs/Content");

const PAGE: string = "self-hosted/twilio-integration.md";

const LANGUAGES: Array<string> = [...SUPPORTED_DOCS_LANGUAGE_CODES];

// The section's heading, in each language.
const HEADINGS: Record<string, string> = {
  en: "## 5. Verify team members' phone numbers",
  de: "## 5. Telefonnummern der Teammitglieder verifizieren",
  fr: "## 5. Vérifier les numéros de téléphone des membres de l'équipe",
  // The Spanish docs speak to the reader as tú, as the rest of them do.
  es: "## 5. Verifica los números de teléfono de los miembros del equipo",
  it: "## 5. Verificare i numeri di telefono dei membri del team",
  pt: "## 5. Verifique os números de telefone dos membros da equipe",
  nl: "## 5. Telefoonnummers van teamleden verifiëren",
  da: "## 5. Bekræft teammedlemmers telefonnumre",
  no: "## 5. Bekreft teammedlemmenes telefonnumre",
  sv: "## 5. Verifiera teammedlemmarnas telefonnummer",
  ru: "## 5. Подтверждение номеров телефонов участников команды",
  ja: "## 5. チームメンバーの電話番号を確認する",
  ko: "## 5. 팀원의 전화번호 인증",
  "zh-CN": "## 5. 验证团队成员的电话号码",
  "zh-TW": "## 5. 驗證團隊成員的電話號碼",
  hi: "## 5. टीम सदस्यों के फ़ोन नंबर सत्यापित करें",
  // The Persian pages number their sections in Persian digits.
  fa: "## ۵. شماره تلفن اعضای تیم را تأیید کنید",
};

const readPage: (language: string) => string = (language: string): string => {
  return fs.readFileSync(path.join(CONTENT_DIR, language, PAGE), "utf8");
};

// Everything from the heading to the next section (Next steps).
const sectionOf: (language: string) => string = (language: string): string => {
  const page: string = readPage(language);
  const start: number = page.indexOf(HEADINGS[language]!);

  if (start === -1) {
    return "";
  }

  const end: number = page.indexOf("\n## ", start + 1);

  return end === -1 ? page.slice(start) : page.slice(start, end);
};

describe("the self-hosted Twilio guide explains how phone numbers are verified", () => {
  it("names a heading for every docs language", () => {
    expect(Object.keys(HEADINGS).sort()).toEqual([...LANGUAGES].sort());
  });

  it.each(LANGUAGES)(
    "%s: has the section once, as the guide's last step, after testing delivery and before Next steps",
    (language: string) => {
      const page: string = readPage(language);
      const heading: string = HEADINGS[language]!;

      expect(page.split(heading).length - 1).toBe(1);

      const headings: Array<string> = page
        .split("\n")
        .filter((line: string) => {
          return line.startsWith("## ");
        });

      // Five numbered sections, then the page's Next steps cards.
      expect(headings).toHaveLength(6);
      expect(headings[headings.length - 2]).toBe(heading);
      expect(page.slice(page.indexOf(heading))).toContain(":::cards");
    },
  );

  /*
   * The fourth: the SMS with the code is in the person's language (#11548).
   * The fifth: a master admin can let a page reach a number an admin added
   * before it is verified (#11265, #12627).
   */
  it.each(LANGUAGES)(
    "%s: is five paragraphs, and names Twilio and SMS in each language",
    (language: string) => {
      const paragraphs: Array<string> = sectionOf(language)
        .split("\n")
        .slice(1)
        .join("\n")
        .trim()
        .split(/\n\s*\n/);

      expect(paragraphs).toHaveLength(5);
      expect(sectionOf(language)).toContain("Twilio");
    },
  );
});

describe("what the English section claims, held to the code", () => {
  const section: string = sectionOf("en");

  it("the code goes out on add, and the dialog says when and until when", () => {
    expect(section).toContain(
      "Adding a phone number for SMS or calls sends its verification code straight away, and the verify dialog opens.",
    );
    expect(section).toContain(
      "It shows when the code was sent and until when it works",
    );
    expect(section).toContain("Nothing needs to be resent before verifying.");
  });

  it("a new code at most once a minute: the resend cooldown", () => {
    expect(section).toContain("at most once a minute");
    expect(RESEND_COOLDOWN_SECONDS).toBe(60);
  });

  it("when no code can be sent, the dialog says why, and such a number is not added", () => {
    expect(section).toContain(
      "When no code can be sent, the dialog says why instead of claiming one was sent",
    );
    expect(section).toContain(
      "A number whose first code cannot be sent is not added, and the form shows the reason",
    );
  });

  it("the installation-wide configuration it points back to is the page the server names", () => {
    expect(readPage("en")).toContain(SERVER_TWILIO_SETTINGS_PAGE);
  });

  it("SMS verification covers calls, and not the other way round, with the reason", () => {
    expect(section).toContain(
      "A number verified for SMS is also verified for calls, with no second code.",
    );
    expect(section).toContain(
      "Verifying by call does not verify SMS, because a number that takes calls, such as a landline, cannot always receive texts.",
    );
  });

  /*
   * The self-hosted switch that lets a page reach an SMS or call number a
   * Project Owner or Project Admin added before its owner verifies it
   * (#11265), as How to Reach Me offers such a number (#12627): where it
   * is, that no code is sent then, that it starts off, and that Cloud has
   * none.
   */
  it("a master admin can let a page reach a number an admin added before it is verified, on a self-hosted server only", () => {
    const flat: (relative: string) => string = (relative: string): string => {
      return fs
        .readFileSync(path.join(REPO_ROOT, relative), "utf8")
        .replace(/\s+/g, " ");
    };
    const callSms: string =
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/";
    const card: string = flat(`${callSms}UnverifiedAdminPhonePolicyCard.tsx`);
    const settingsPage: string = flat(`${callSms}Index.tsx`);
    const globalConfig: string = flat(
      "Common/Models/DatabaseModels/GlobalConfig.ts",
    );
    const column: string = globalConfig.slice(
      globalConfig.indexOf("Self-hosted opt-in (issue #11265)"),
      globalConfig.indexOf("public allowUnverifiedAdminPhoneNotifications"),
    );

    expect(section).toContain(
      "A master admin can let a page reach an SMS or call number that a **Project Owner** or **Project Admin** added for a teammate, before its owner verifies it: turn on **Allow paging admin-added phone numbers before verification** in the **Admin-Added Phone Verification** card under **More settings** in **Admin Dashboard > Settings > Call and SMS**.",
    );
    expect(section).toContain(
      "No code is then sent when such a number is added, and it can go on a step of the person's How to Reach Me without waiting, marked unverified until they verify it: see [Rules for a teammate](/docs/notifications/on-call-rules#rules-for-a-teammate).",
    );
    expect(section).toContain(
      "The switch starts off, and while it is off a page reaches a number only once its owner has verified it. OneUptime Cloud does not offer it.",
    );

    // The card and its switch, folded under More settings on Call and SMS.
    expect(card).toContain(
      'cardTitle: translationKey("Admin-Added Phone Verification"),',
    );
    expect(card).toContain(
      'switchTitle: translationKey( "Allow paging admin-added phone numbers before verification", ),',
    );
    expect(card).toContain('column="allowUnverifiedAdminPhoneNotifications"');
    expect(settingsPage).toContain(
      '{!BILLING_ENABLED ? ( <AdvancedPageSection dataTestId="call-sms-more-settings"',
    );
    expect(
      settingsPage.indexOf("<UnverifiedAdminPhonePolicyCard"),
    ).toBeGreaterThan(settingsPage.indexOf("<AdvancedPageSection"));

    // Off until a master admin turns it on.
    expect(column).toContain("defaultValue: false,");
    expect(column).toContain("default: false,");

    // Not on OneUptime Cloud: no card, and the switch reads off.
    expect(card).toContain("if (isBillingEnabled) { return <></>; }");
    expect(flat("Common/Server/Services/GlobalConfigService.ts")).toContain(
      "public async getAllowUnverifiedAdminPhoneNotifications( isBillingEnabled: boolean = IsBillingEnabled, ): Promise<boolean> { if (isBillingEnabled) { return false; }",
    );

    // No code when such a number is added, with the switch on.
    for (const service of ["UserSmsService", "UserCallService"]) {
      expect(flat(`Common/Server/Services/${service}.ts`)).toContain(
        "const skipMandatoryVerificationCode: boolean = Boolean(createdItem.isAddedByAdmin) && (await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications()); if (!skipMandatoryVerificationCode) {",
      );
    }

    // Who adds one: a Project Owner or Project Admin, for someone else.
    const adminApi: string = flat(
      "Common/Server/API/UserNotificationMethodAdminAPI.ts",
    );
    const manage: string = adminApi.slice(
      adminApi.indexOf("const MANAGE_PERMISSIONS"),
      adminApi.indexOf("];", adminApi.indexOf("const MANAGE_PERMISSIONS")),
    );

    expect(manage).toContain("Permission.ProjectOwner");
    expect(manage).toContain("Permission.ProjectAdmin");
    expect(
      flat("Common/Server/Services/UserNotificationMethodAdminService.ts"),
    ).toContain(
      "model.isAddedByAdmin = !data.actorUserId || data.actorUserId.toString() !== data.userId.toString();",
    );
  });

  it("never the old claim that a code was sent", () => {
    for (const language of LANGUAGES) {
      expect(readPage(language)).not.toContain("We have sent a SMS");
    }
  });

  /*
   * The SMS with the code, in the language its person reads OneUptime in
   * (#11548): one part in every language, GSM-7 in Latin letters and UCS-2
   * in another script, the code at its end as plain digits.
   */
  it("the SMS with the code is in the person's language, in one SMS, the code at its end", () => {
    expect(section).toContain(
      "The SMS with the code is in the language the person reads OneUptime in, as the call is, with the code at its end as plain digits.",
    );
    expect(section).toContain(
      "It fits in one SMS in every language: one written in Latin letters goes out in the GSM-7 alphabet, so a few accents, such as Spanish's ó, are left off, and one in another script, such as Russian or Japanese, in Unicode.",
    );

    for (const language of SUPPORTED_DASHBOARD_LANGUAGE_CODES) {
      for (const kind of Object.values(VerificationCodeSmsKind)) {
        const text: string = getVerificationCodeSms({
          code: "482913",
          kind: kind,
          translator: getCodeTextTranslator(language),
        });

        expect({
          language,
          kind,
          parts: countSmsSegments(text).segments,
        }).toEqual({ language, kind, parts: 1 });
        expect(text.endsWith("482913")).toBe(true);
      }
    }

    // Spanish's ó is left off in GSM-7; Russian and Japanese go out in Unicode.
    expect(
      getVerificationCodeSms({
        code: "482913",
        translator: getCodeTextTranslator("es"),
      }),
    ).not.toContain("ó");
    for (const language of ["es", "ru", "ja"]) {
      expect({
        language,
        encoding: countSmsSegments(
          getVerificationCodeSms({
            code: "482913",
            translator: getCodeTextTranslator(language),
          }),
        ).encoding,
      }).toEqual({
        language,
        encoding: language === "es" ? SmsEncoding.Gsm7 : SmsEncoding.Ucs2,
      });
    }
  });
});
