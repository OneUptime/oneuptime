import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { readDashboardLocale } from "Common/Tests/Helpers/DashboardLocales";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * SYNTHETIC MONITORS FOLLOW THE PROBE'S PRIVATE NETWORK SETTING, IN EVERY
 * LANGUAGE (#13164).
 *
 * 643317585e0 made Synthetic monitors follow
 * PROBE_ALLOW_PRIVATE_NETWORK_MONITORS and said so in English: the private
 * network page's table, diagram and paragraph on the monitor types with
 * their own transports, and its bullets on a refused hostname and on who
 * can reach what you allowed; the synthetic monitor page's lines on the
 * probe it needs and on what the script can reach. The translations kept
 * the lines they had, so a reader of 14 languages learned that a Synthetic
 * monitor is outside the setting, one of the types with their own
 * transports, and the synthetic monitor page said nothing of the probe's
 * policy in any of them.
 *
 * Each of those lines says it in every language the page is in, on the
 * line the English says it on, naming the type, the probe and the Website
 * type as that language's Dashboard draws them.
 */

const DOCS: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "FeatureSet",
  "Docs",
  "Content",
);

const PRIVATE_NETWORK_PAGE: string = "self-hosted/private-network-access.md";
const SYNTHETIC_MONITOR_PAGE: string = "monitor/synthetic-monitor.md";

// The type's title in the picker, the locales' key for it.
const SYNTHETIC: string = MonitorType.SyntheticMonitor;
const WEBSITE: string = MonitorType.Website;
// The type the private network page lists last among those with their own transports.
const NETWORK_PATH: string = "Network Path";

function readPage(language: string, page: string): Array<string> {
  return fs.readFileSync(path.join(DOCS, language, page), "utf8").split("\n");
}

// A word as `language`'s Dashboard draws it; English where it has none.
function drawn(language: string, english: string): string {
  return readDashboardLocale(language)[english] || english;
}

// A line as a reader reads it: no bold markers, a diagram's breaks as spaces.
function readable(line: string): string {
  return line
    .replace(/\*\*/g, "")
    .replace(/<br\/>/g, " ")
    .toLowerCase();
}

function namesSynthetic(language: string, line: string): boolean {
  return readable(line).includes(drawn(language, SYNTHETIC).toLowerCase());
}

// The types a line lists before Network Path: those with their own transports.
function ownTransports(language: string, line: string): string {
  const text: string = readable(line);
  const at: number = text.indexOf(drawn(language, NETWORK_PATH).toLowerCase());

  return at < 0 ? text : text.slice(0, at);
}

// The index of the one English line `isLine` finds.
function englishLine(page: string, isLine: (line: string) => boolean): number {
  const found: Array<number> = readPage("en", page)
    .map((line: string, index: number): number => {
      return isLine(line) ? index : -1;
    })
    .filter((index: number): boolean => {
      return index >= 0;
    });

  expect(found).toHaveLength(1);

  return found[0] as number;
}

const LANGUAGES: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return (
      fs.existsSync(path.join(DOCS, language, PRIVATE_NETWORK_PAGE)) &&
      fs.existsSync(path.join(DOCS, language, SYNTHETIC_MONITOR_PAGE))
    );
  },
);

// The private network page's lines that name the types the setting governs.
const GOVERNED_LINES: Record<string, (line: string) => boolean> = {
  "the table's monitors row": (line: string): boolean => {
    return line.startsWith("| API, Website,");
  },
  "the diagram's monitors": (line: string): boolean => {
    return line.trim().startsWith('Monitors["');
  },
  "the paragraph on the types with their own transports": (
    line: string,
  ): boolean => {
    return line.startsWith("Network-native monitor types");
  },
  "the monitors a refused hostname is reported by": (line: string): boolean => {
    return line.startsWith('- _"Monitor target host');
  },
  "the monitors whose authors reach what you allowed": (
    line: string,
  ): boolean => {
    return line.startsWith("- **Anyone who can author");
  },
};

/*
 * Loopback, as each language's private network page names the addresses a
 * probe refuses whatever its setting (PrivateNetworkAccessDocs).
 */
const LOOPBACK: Record<string, string> = {
  en: "loopback",
  de: "loopback",
  fr: "loopback",
  es: "loopback",
  it: "loopback",
  pt: "loopback",
  nl: "loopback",
  da: "loopback",
  sv: "loopback",
  no: "loopback",
  ru: "loopback",
  ja: "ループバック",
  ko: "루프백",
  "zh-CN": "环回",
  "zh-TW": "回送",
  hi: "लूपबैक",
  fa: "بازگشتی",
};

const OWN_TRANSPORTS_LINE: string =
  "the paragraph on the types with their own transports";

describe("the private network page names Synthetic monitors among those the probe's setting governs", () => {
  test("in English, on each line this test reads", () => {
    for (const isLine of Object.values(GOVERNED_LINES)) {
      const line: string = readPage("en", PRIVATE_NETWORK_PAGE)[
        englishLine(PRIVATE_NETWORK_PAGE, isLine)
      ]!;

      expect(namesSynthetic("en", line)).toBe(true);
    }
  });

  test("the languages it is read in are every docs language", () => {
    expect(LANGUAGES.length).toBeGreaterThanOrEqual(17);
  });

  test.each(LANGUAGES)(
    "%s: on the English page's lines, by the Dashboard's name for the type",
    (language: string) => {
      const lines: Array<string> = readPage(language, PRIVATE_NETWORK_PAGE);

      const missing: Array<string> = Object.entries(GOVERNED_LINES)
        .filter(([, isLine]: [string, (line: string) => boolean]): boolean => {
          return !namesSynthetic(
            language,
            lines[englishLine(PRIVATE_NETWORK_PAGE, isLine)] || "",
          );
        })
        .map(([name]: [string, (line: string) => boolean]): string => {
          return name;
        });

      expect({ language, missing }).toEqual({ language, missing: [] });
    },
  );

  test.each(LANGUAGES)(
    "%s: and not among the types with their own transports",
    (language: string) => {
      const line: string =
        readPage(language, PRIVATE_NETWORK_PAGE)[
          englishLine(
            PRIVATE_NETWORK_PAGE,
            GOVERNED_LINES[OWN_TRANSPORTS_LINE]!,
          )
        ] || "";
      const listed: string = ownTransports(language, line);

      expect({
        language,
        synthetic:
          listed.includes("synthetic") ||
          listed.includes(drawn(language, SYNTHETIC).toLowerCase()),
      }).toEqual({ language, synthetic: false });
    },
  );
});

describe("the synthetic monitor page says the probe holds the script's requests to its private network policy", () => {
  const scriptLine: (line: string) => boolean = (line: string): boolean => {
    return line.startsWith("The script runs in a browser worker");
  };
  const probeLine: (line: string) => boolean = (line: string): boolean => {
    return line.startsWith("- A **probe** that can reach your web app.");
  };

  test("in every language the page is in, with its word for loopback from its private network page", () => {
    expect(Object.keys(LOOPBACK).sort()).toEqual([...LANGUAGES].sort());

    for (const language of LANGUAGES) {
      expect({
        language,
        named: readPage(language, PRIVATE_NETWORK_PAGE)
          .join("\n")
          .toLowerCase()
          .includes(LOOPBACK[language]!),
      }).toEqual({ language, named: true });
    }
  });

  test.each(LANGUAGES)(
    "%s: where it asks for a custom probe, the addresses a synthetic monitor never reaches on one",
    (language: string) => {
      const line: string = readable(
        readPage(language, SYNTHETIC_MONITOR_PAGE)[
          englishLine(SYNTHETIC_MONITOR_PAGE, probeLine)
        ] || "",
      );

      expect({
        language,
        loopback: line.includes(LOOPBACK[language]!),
      }).toEqual({ language, loopback: true });
    },
  );

  test.each(LANGUAGES)(
    "%s: naming the probe, and the Website monitors held to the same policy",
    (language: string) => {
      const line: string = readable(
        readPage(language, SYNTHETIC_MONITOR_PAGE)[
          englishLine(SYNTHETIC_MONITOR_PAGE, scriptLine)
        ] || "",
      );

      expect({
        language,
        probe: line.includes(drawn(language, "Probe").toLowerCase()),
        website: line.includes(drawn(language, WEBSITE).toLowerCase()),
      }).toEqual({ language, probe: true, website: true });
    },
  );
});

describe("the checks catch the lines as the translations had them (control)", () => {
  test("a table row and a paragraph that leave Synthetic monitors out of the setting", () => {
    expect(
      namesSynthetic(
        "de",
        "| **Monitore** vom Typ API, Website, Externe Statusseite und Benutzerdefinierter JavaScript-Code | Die eigene Umgebung der **Sonde** | Private Adressen verweigert |",
      ),
    ).toBe(false);
    expect(
      ownTransports(
        "de",
        "Netzwerknahe Monitortypen wie Ping, Port, SSL-Zertifikat, DNS, DNSSEC, SNMP / Netzwerkgerät, SQL-Abfrage, Datenbankzustand, Synthetic und Network Path nutzen ihre eigenen Transporte.",
      ),
    ).toContain("synthetic");
  });

  test("a diagram's label broken over lines still names the type", () => {
    expect(
      namesSynthetic(
        "hi",
        '        Monitors["API, वेबसाइट,<br/>बाहरी स्थिति<br/>पृष्ठ, कस्टम<br/>JavaScript कोड<br/>और सिंथेटिक<br/>मॉनिटर"]',
      ),
    ).toBe(true);
  });
});
