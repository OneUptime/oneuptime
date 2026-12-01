import { DocsFence } from "./DocsContentSupport";
import {
  diagramLabelLines,
  diagramLabels,
  diagramLabelsLeftInEnglish,
} from "./DocsTranslationChecks";
import { describe, expect, it } from "@jest/globals";

/*
 * diagramLabelsLeftInEnglish, the check that a translated diagram says what
 * its English diagram says in the page's own words. The skeleton check
 * compares how two diagrams are built, not what their labels say, so a
 * translation could keep an English label beside translated ones: #11577
 * found three lines of the Storage Arrays diagram in English on all 16
 * translated pages. Proven here on diagrams written in the test: it reports
 * each label a translation draws word for word as the English does, unless
 * the label is only names, numbers and punctuation.
 */

// A diagram as a page's scan reads it.
const fence: (code: string, title?: string) => DocsFence = (
  code: string,
  title?: string,
): DocsFence => {
  return {
    lang: "mermaid",
    info: title === undefined ? "mermaid" : `mermaid title="${title}"`,
    code: code,
    line: 1,
  };
};

// The diagram #11577 found, as the English page drew it.
const ENGLISH: string = [
  "flowchart TB",
  '    collector["Collector"] -->|"FlashArray,<br/>Purity//FA 6.7+"| array["The array,<br/>port 443"]',
  '    collector -->|"older FlashArray,<br/>FlashBlade"| exporter["Pure\'s<br/>exporter"]',
  '    collector -->|"OTLP"| oneuptime["OneUptime"]',
  '    collector -->|"PowerStore"| dell["Dell\'s<br/>exporter"]',
  '    dell -->|"user and password"| array',
  '    array -->|"syslog, port 5514"| syslog["Syslog collector"]',
].join("\n");

// The French page then: its own words, but for the PowerStore lines.
const FRENCH: string = [
  "flowchart TB",
  '    collector["Collecteur"] -->|"FlashArray,<br/>Purity//FA 6.7+"| array["La baie,<br/>port 443"]',
  '    collector -->|"FlashArray ancien,<br/>FlashBlade"| exporter["Exporteur<br/>de Pure"]',
  '    collector -->|"OTLP"| oneuptime["OneUptime"]',
  '    collector -->|"PowerStore"| dell["Dell\'s<br/>exporter"]',
  '    dell -->|"user and password"| array',
  '    array -->|"syslog, port 5514"| syslog["Syslog collector"]',
].join("\n");

const NAMES: ReadonlyArray<string> = [
  "OneUptime",
  "Collector",
  "OTLP",
  "FlashArray",
  "FlashBlade",
  "Purity//FA",
  "Pure",
  "Dell",
  "PowerStore",
  "syslog",
];

describe("diagramLabelsLeftInEnglish", () => {
  it("reports the labels a translation left in English, as #11577 found them", () => {
    expect(
      diagramLabelsLeftInEnglish(fence(ENGLISH), fence(FRENCH), NAMES),
    ).toEqual([
      "Dell's exporter",
      "user and password",
      "syslog, port 5514",
      "Syslog collector",
    ]);
  });

  it("passes a diagram in the page's own words, keeping names, numbers and punctuation as written", () => {
    const translated: string = FRENCH.replace(
      'dell["Dell\'s<br/>exporter"]',
      'dell["Exporteur<br/>de Dell"]',
    )
      .replace('"user and password"', '"utilisateur et<br/>mot de passe"')
      .replace('"syslog, port 5514"', '"syslog sur le<br/>port 5514"')
      .replace('"Syslog collector"', '"Collecteur<br/>syslog"');

    expect(
      diagramLabelsLeftInEnglish(fence(ENGLISH), fence(translated), NAMES),
    ).toEqual([]);
    // "FlashArray, Purity//FA 6.7+", "OTLP", "PowerStore" and "OneUptime" are only names.
    expect(
      diagramLabelsLeftInEnglish(fence(ENGLISH), fence(ENGLISH), NAMES),
    ).toEqual([
      "The array, port 443",
      "older FlashArray, FlashBlade",
      "Pure's exporter",
      "Dell's exporter",
      "user and password",
      "syslog, port 5514",
      "Syslog collector",
    ]);
  });

  it("reads a label broken at another place, or spaced another way, as the same words", () => {
    const rebroken: string = ENGLISH.replace(
      '"user and password"',
      '"user and<br/>password"',
    ).replace('"syslog, port 5514"', '"syslog,  port<br />5514"');

    expect(
      diagramLabelsLeftInEnglish(fence(ENGLISH), fence(rebroken), [
        ...NAMES,
        "The array, port 443",
        "older",
        "Pure's exporter",
        "Dell's exporter",
        "Syslog collector",
      ]),
    ).toEqual(["user and password", "syslog, port 5514"]);
  });

  it("reads the caption the docs draw under a diagram", () => {
    const code: string = 'flowchart LR\n    a["OneUptime"] --> b["OTLP"]';

    expect(
      diagramLabelsLeftInEnglish(
        fence(code, "From the array to OneUptime"),
        fence(code, "From the array to OneUptime"),
        NAMES,
      ),
    ).toEqual(["From the array to OneUptime"]);
    expect(
      diagramLabelsLeftInEnglish(
        fence(code, "From the array to OneUptime"),
        fence(code, "De la baie à OneUptime"),
        NAMES,
      ),
    ).toEqual([]);
  });

  it("takes out the longest name first, wherever it stands", () => {
    const english: string =
      'flowchart LR\n    a["NetApp Harvest"] --> b["NetApp storage"]';

    expect(
      diagramLabelsLeftInEnglish(fence(english), fence(english), [
        "NetApp",
        "NetApp Harvest",
      ]),
    ).toEqual(["NetApp storage"]);
  });

  it("pairs nothing in a diagram built another way: the skeleton check names it", () => {
    const rebuilt: string = FRENCH.replace("dell -->", "exporter -->");

    expect(
      diagramLabelsLeftInEnglish(fence(ENGLISH), fence(rebuilt), NAMES),
    ).toEqual([]);
    // A caption on one and not the other is another build too.
    expect(
      diagramLabelsLeftInEnglish(
        fence(ENGLISH, "From the array to OneUptime"),
        fence(ENGLISH),
        NAMES,
      ),
    ).toEqual([]);
  });

  it("reads a sequence diagram's names, messages and notes", () => {
    const english: string = [
      "sequenceDiagram",
      "    participant P as Probe",
      "    participant O as OneUptime",
      "    P->>O: Report the check",
      "    Note over O: Stores it",
    ].join("\n");
    const translated: string = english.replace(
      "Report the check",
      "Meldet die Prüfung",
    );

    expect(
      diagramLabelsLeftInEnglish(fence(english), fence(translated), [
        "OneUptime",
      ]),
    ).toEqual(["Probe", "Stores it"]);
  });
});

describe("diagramLabels", () => {
  it("reads every label whole, and diagramLabelLines breaks each at its <br/>s", () => {
    expect(diagramLabels(FRENCH)).toEqual([
      "Collecteur",
      "FlashArray,<br/>Purity//FA 6.7+",
      "La baie,<br/>port 443",
      "FlashArray ancien,<br/>FlashBlade",
      "Exporteur<br/>de Pure",
      "OTLP",
      "OneUptime",
      "PowerStore",
      "Dell's<br/>exporter",
      "user and password",
      "syslog, port 5514",
      "Syslog collector",
    ]);
    expect(diagramLabelLines(FRENCH).slice(0, 5)).toEqual([
      "Collecteur",
      "FlashArray,",
      "Purity//FA 6.7+",
      "La baie,",
      "port 443",
    ]);
  });
});
