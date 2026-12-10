import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE GERMAN MATRIX WORDS SAY "SIE" (#13474).
 *
 * The German Dashboard, and the German pages of the Slack, Microsoft Teams
 * and Mattermost integrations, address the reader as "Sie". The Matrix
 * integration (#13453) brought 30 German strings and a German docs page that
 * said "du": "Verbinde dein Matrix-Konto", "Versuche es in einer Minute
 * erneut", "Bevor du beginnst". They say it formally now, in the words their
 * Slack and Mattermost counterparts use ("Ihr Matrix-Konto verbinden",
 * "Versuchen Sie es in einer Minute erneut"), and this keeps it so.
 */

const APP: string = path.resolve(__dirname, "../..");
const LOCALES: string = path.join(APP, "FeatureSet/Dashboard/src/Locales");
const GERMAN_MATRIX_PAGE: string = path.join(
  APP,
  "FeatureSet/Docs/Content/de/workspace-connections/matrix.md",
);

// A string of the Matrix integration, by its English: what names Matrix or its parts.
const MATRIX_STRING: RegExp =
  /Matrix|[Hh]omeserver|Appservice|Tchap|BwMessenger|Synapse|Pantalaimon|hs_token|\b[Rr]ooms?\b/;

// MITRE ATT&CK's matrix is not the chat integration.
const NOT_THE_CHAT: RegExp = /ATT&CK|MITRE/;

/*
 * The informal "you": its pronouns, and the du-imperatives these strings
 * were written with. A formal imperative ends in -en ("Verbinden Sie"),
 * which no word here matches. Words are told apart by letters, umlauts
 * included: \b reads "Ö" as no letter, and would miss "Öffne".
 */
const INFORMAL: RegExp =
  /(?<!\p{L})(?:du|dich|dir|dein|deine|deinen|deinem|deiner|deines|kannst|hast|bist|findest|Verbinde|Sende|Öffne|Klicke|Lade|Prüfe|Gib|Nenne|Versuche|Erstelle|Registriere|Verwende|Setze|Erzeuge|Verweise|Hinterlege|Deaktiviere|Wähle|Reagiere|Verknüpfe|Trage|Speichere|Starte|Schalte|Konfiguriere|Ergänze|Klappe|Bitte die|Bitte sie)(?!\p{L})/iu;

// The formal "you", as the Slack and Mattermost strings say it: "Sie", "Ihr".
const FORMAL: RegExp = /\bSie\b|\bIhr/;

type Strings = Record<string, unknown>;

function readLocale(language: string): Strings {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as Strings;
}

const ENGLISH: Strings = readLocale("en");
const GERMAN: Strings = readLocale("de");

const MATRIX_KEYS: Array<string> = Object.keys(ENGLISH).filter(
  (key: string): boolean => {
    return (
      typeof ENGLISH[key] === "string" &&
      MATRIX_STRING.test(key) &&
      !NOT_THE_CHAT.test(key)
    );
  },
);

describe("the German Matrix strings of the Dashboard", () => {
  test("are found, for this suite to read", () => {
    expect(MATRIX_KEYS.length).toBeGreaterThan(50);
    expect(MATRIX_KEYS).toContain("Connect your Matrix account");
  });

  test("address the reader as Sie, never du", () => {
    const informal: Array<string> = MATRIX_KEYS.filter(
      (key: string): boolean => {
        const german: unknown = GERMAN[key];

        return typeof german === "string" && INFORMAL.test(german);
      },
    ).map((key: string): string => {
      return `${key} => ${GERMAN[key] as string}`;
    });

    expect(informal).toEqual([]);
  });

  test("say what their Slack and Mattermost counterparts say, in the formal form", () => {
    const counterparts: Array<[string, string]> = [
      [
        "Your Matrix account is connected",
        "Your Mattermost account is connected",
      ],
      ["Connect your Matrix account", "Connect your Mattermost account"],
      [
        "Matrix didn't answer. Try again in a minute.",
        "Mattermost didn't answer. Try again in a minute.",
      ],
      [
        "You do not have permission to connect this project to Matrix.",
        "You do not have permission to connect this project to Mattermost.",
      ],
      [
        "You're not in this room. It's public: open it in Matrix to join.",
        "You're not in this channel. It's public: open it in Mattermost to join.",
      ],
    ];

    for (const [matrix, mattermost] of counterparts) {
      expect({
        mattermost,
        sie: FORMAL.test(GERMAN[mattermost] as string),
      }).toEqual({ mattermost, sie: true });
      expect({
        matrix,
        sie: FORMAL.test(GERMAN[matrix] as string),
      }).toEqual({ matrix, sie: true });
    }

    expect(GERMAN["Connect your Matrix account"]).toBe(
      "Ihr Matrix-Konto verbinden",
    );
    expect(GERMAN["Matrix didn't answer. Try again in a minute."]).toBe(
      "Matrix hat nicht geantwortet. Versuchen Sie es in einer Minute erneut.",
    );
  });
});

describe("the German Matrix docs page", () => {
  const page: string = fs.readFileSync(GERMAN_MATRIX_PAGE, "utf8");

  test("addresses the reader as Sie, never du", () => {
    const informal: Array<string> = page
      .split("\n")
      .filter((line: string): boolean => {
        return INFORMAL.test(line);
      });

    expect(informal).toEqual([]);
    expect(page).toContain("## Bevor Sie beginnen");
  });

  test("quotes the button that connects your own account as the German Dashboard draws it", () => {
    expect(page).toContain(
      `**${GERMAN["Connect your Matrix account"] as string}**`,
    );
  });
});
