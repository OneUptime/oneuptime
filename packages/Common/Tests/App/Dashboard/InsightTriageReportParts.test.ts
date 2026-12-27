import { describe, expect, test } from "@jest/globals";
import {
  InsightTriageReportParts,
  readInsightTriageReport,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIInsights/InsightTriageReportParts";
import { InvestigationReportSection } from "../../../Utils/AI/InvestigationReport";

/*
 * WHAT AN INSIGHT'S PAGE SHOWS OF ITS TRIAGE FIRST (issue #14343).
 *
 * Whoever opens a finding reads the likely cause, the impact when it was
 * measured and the first thing to do; the rest of the report waits under
 * Details, and nothing of it is lost. That holds for the reports kept
 * already - six sections long, in any language, or without a heading - as
 * for the short ones.
 */

const HEADING: string = "## 🧠 AI — Automated Root Cause Analysis";
const CHECKED: string = [
  "**Evidence checked**",
  "- **[C1]** Failed requests of checkout-api — 214 row(s)",
  "- **[C2]** Pool waits of checkout-api — 60 row(s)",
].join("\n");
const FOOTER: string = [
  "---",
  "*Investigated automatically by OneUptime AI — read-only, 2 queries run across your own telemetry using claude-sonnet-4. This is an AI-generated first pass; verify before acting.*",
].join("\n");

// A report as the triage keeps it: its heading, what the model wrote, what it checked.
function kept(analysis: string): string {
  return [HEADING, analysis, CHECKED, FOOTER].join("\n\n");
}

function read(analysis: string): InsightTriageReportParts {
  return readInsightTriageReport(kept(analysis));
}

function titles(parts: InsightTriageReportParts): Array<string> {
  return parts.rest.sections.map(
    (section: InvestigationReportSection): string => {
      return section.title;
    },
  );
}

const SUMMARY: string =
  "checkout-api refuses 3% of its requests since release 4.2.1 [C1].";
const ROOT_CAUSE: string =
  "Release 4.2.1 cut its pool from 40 connections to 10 [C2].";

const SIX_SECTIONS: string = [
  "**Summary**",
  SUMMARY,
  "",
  "**Impact**",
  "- **Users:** about 1,240 failed requests since 14:02 [C1].",
  "- **Services:** checkout-api and cart-api, which calls it [C1].",
  "- **SLOs:** not measured: no SLO covers checkout-api.",
  "",
  "**Most likely root cause**",
  ROOT_CAUSE,
  "",
  "**Evidence**",
  "- Pool waits rose from 0 to 1,900 within a minute [C2].",
  "",
  "**Ruled out**",
  "- **The database itself:** its CPU stayed under 30% [C2].",
  "",
  "**Suggested next steps**",
  "1. Set `pool.max` back to 40 in `config/database.ts`.",
  "2. Alert on pool waits above 100.",
  "",
  "Classification: code-fault",
].join("\n");

describe("the report of an older triage, six sections long", () => {
  const parts: InsightTriageReportParts = read(SIX_SECTIONS);

  test("shows its summary, the impact it measured and its first step", () => {
    expect(parts.cause).toBe(SUMMARY);
    expect(parts.causeTitle).toBeNull();
    expect(parts.impact).toBe(
      "**Users:** about 1,240 failed requests since 14:02 [C1].",
    );
    expect(parts.nextStep).toBe(
      "Set `pool.max` back to 40 in `config/database.ts`.",
    );
  });

  test("keeps under Details every section it did not show whole, as written", () => {
    expect(titles(parts)).toEqual([
      "Impact",
      "Most likely root cause",
      "Evidence",
      "Ruled out",
      "Suggested next steps",
    ]);
    expect(parts.rest.sections[0]!.markdown).toContain(
      "not measured: no SLO covers checkout-api.",
    );
    expect(parts.rest.sections[4]!.markdown).toBe(
      "1. Set `pool.max` back to 40 in `config/database.ts`.\n2. Alert on pool waits above 100.",
    );
    // Said above already, so not a second time.
    expect(parts.rest.summary).toBeUndefined();
  });

  test("keeps the queries, the model and how many queries it ran", () => {
    expect(parts.rest.evidenceChecked).toEqual([
      {
        citationId: "C1",
        label: "Failed requests of checkout-api",
        rowCount: 214,
      },
      { citationId: "C2", label: "Pool waits of checkout-api", rowCount: 60 },
    ]);
    expect(parts.rest.footer?.modelName).toBe("claude-sonnet-4");
    expect(parts.rest.footer?.queryCount).toBe(2);
  });
});

describe("a short report", () => {
  test("is shown whole: nothing but its queries waits under Details", () => {
    const parts: InsightTriageReportParts = read(
      [
        "**Summary**",
        SUMMARY,
        "",
        "**Impact**",
        "1,240 of 38,000 requests failed in the last hour [C1].",
        "",
        "**Suggested next steps**",
        "Set `pool.max` back to 40 in `config/database.ts`.",
        "",
        "Classification: code-fault",
      ].join("\n"),
    );

    expect(parts).toMatchObject({
      cause: SUMMARY,
      causeTitle: null,
      impact: "1,240 of 38,000 requests failed in the last hour [C1].",
      nextStep: "Set `pool.max` back to 40 in `config/database.ts`.",
    });
    expect(parts.rest.sections).toEqual([]);
    expect(parts.rest.evidenceChecked).toHaveLength(2);
  });

  test("without an impact and a step, it is its summary", () => {
    const parts: InsightTriageReportParts = read(`**Summary**\n${SUMMARY}`);

    expect(parts).toMatchObject({ cause: SUMMARY, impact: "", nextStep: "" });
    expect(parts.rest.sections).toEqual([]);
  });
});

describe("the impact is shown when it was measured", () => {
  test.each([
    {
      name: "a sentence with a number",
      impact: "3% of the requests failed [C1].",
      shown: "3% of the requests failed [C1].",
      isWhole: true,
    },
    {
      name: "a number in another script's digits",
      impact: "‏۱۲ کاربر خطا دیدند [C1].",
      shown: "‏۱۲ کاربر خطا دیدند [C1].",
      isWhole: true,
    },
    {
      name: "a sentence whose only number is its citation",
      impact: "Some requests failed [C1].",
      shown: "",
      isWhole: false,
    },
    {
      name: "why there is none, a number in it",
      impact: "Not measured: checkout-api sent no traces for 24 hours.",
      shown: "",
      isWhole: false,
    },
    {
      name: "a list of which every line says a number",
      impact: "- **Users:** 12 of 400 [C1].\n- **Services:** 2 [C2].",
      shown: "- **Users:** 12 of 400 [C1].\n- **Services:** 2 [C2].",
      isWhole: true,
    },
    {
      name: "a list of which one line says a number",
      impact:
        "- **Users:** not measured: no traces.\n- **Services:** 2, checkout-api and cart-api [C2].\n- **SLOs:** none [C1].",
      shown: "**Services:** 2, checkout-api and cart-api [C2].",
      isWhole: false,
    },
    {
      name: "a list of which no line says a number",
      impact:
        "- **Users:** not measured: no traces for 24 hours.\n- **SLOs:** none.",
      shown: "",
      isWhole: false,
    },
  ])(
    "$name",
    (data: {
      name: string;
      impact: string;
      shown: string;
      isWhole: boolean;
    }) => {
      const parts: InsightTriageReportParts = read(
        `**Summary**\n${SUMMARY}\n\n**Impact**\n${data.impact}`,
      );

      expect(parts.impact).toBe(data.shown);
      expect(titles(parts)).toEqual(data.isWhole ? [] : ["Impact"]);
    },
  );

  test("a list longer than a card draws is whole under Details", () => {
    const lines: Array<string> = Array.from(
      { length: 9 },
      (_value: unknown, index: number): string => {
        return `- **Service ${index}:** ${index} errors.`;
      },
    );
    const parts: InsightTriageReportParts = read(
      `**Summary**\n${SUMMARY}\n\n**Impact**\n${lines.join("\n")}`,
    );

    expect(parts.impact.split("\n")).toHaveLength(8);
    expect(parts.rest.sections[0]!.markdown).toBe(lines.join("\n"));
  });
});

describe("one step is shown, the first", () => {
  test.each([
    {
      name: "a numbered list",
      steps: "1. Roll back.\n2. Raise the limit.\n3. Alert on it.",
      shown: "Roll back.",
      isWhole: false,
    },
    {
      name: "a list with dashes",
      steps: "- Roll back.\n- Raise the limit.",
      shown: "Roll back.",
      isWhole: false,
    },
    {
      name: "a list with brackets and blank lines between its items",
      steps: "1) Roll back.\n\n2) Raise the limit.",
      shown: "Roll back.",
      isWhole: false,
    },
    {
      name: "a list of one",
      steps: "1. Roll back.",
      shown: "Roll back.",
      isWhole: true,
    },
    {
      name: "a step with a command and a smaller list, which belong to it",
      steps:
        "1. Roll back:\n   ```sh\n   git revert 4f2a\n   ```\n   - then deploy\n     to production\n2. Raise the limit.",
      shown:
        "Roll back:\n```sh\ngit revert 4f2a\n```\n- then deploy\n  to production",
      isWhole: false,
    },
    {
      name: "a line that runs on without an indent",
      steps: "- Roll back\nto 4.2.0.\n- Raise the limit.",
      shown: "Roll back\nto 4.2.0.",
      isWhole: false,
    },
    {
      name: "a paragraph: it cannot be split",
      steps: "Roll back. Then:\n- raise the limit\n- alert on it",
      shown: "Roll back. Then:\n- raise the limit\n- alert on it",
      isWhole: true,
    },
  ])(
    "$name",
    (data: {
      name: string;
      steps: string;
      shown: string;
      isWhole: boolean;
    }) => {
      const parts: InsightTriageReportParts = read(
        `**Summary**\n${SUMMARY}\n\n**Suggested next steps**\n${data.steps}\n\nClassification: code-fault`,
      );

      expect(parts.nextStep).toBe(data.shown);
      expect(titles(parts)).toEqual(
        data.isWhole ? [] : ["Suggested next steps"],
      );
    },
  );
});

describe("the verdict's line is for OneUptime, never for the reader", () => {
  test.each([
    "Classification: code-fault",
    "Classification: user-error",
    "Classification: expected-denial",
    "Classification: infrastructure",
    "Classification: unknown",
    "**Classification:** code-fault",
    "**Classification: code-fault**",
    "  classification = Code-Fault.",
    "`Classification: code-fault`",
  ])("%s", (line: string) => {
    const withSections: InsightTriageReportParts = read(
      `**Summary**\n${SUMMARY}\n\n${line}`,
    );
    const withoutSections: InsightTriageReportParts = read(
      `The pool is too small.\n\n${line}`,
    );

    expect(withSections.cause).toBe(SUMMARY);
    expect(withoutSections.cause).toBe("The pool is too small.");
  });

  test.each([
    "Classification: code-fault, because the pool is set in the code.",
    "Classification: a wrong setting",
    "The classification: code-fault",
  ])("a line that says more stays: %s", (line: string) => {
    expect(read(`**Summary**\n${line}`).cause).toBe(line);
  });
});

describe("a report that cannot be split is shown whole", () => {
  test("one without a heading", () => {
    const analysis: string =
      "The gateway refuses expired sessions on purpose [C1].\n\n1. Nothing to do.";
    const parts: InsightTriageReportParts = read(
      `${analysis}\n\nClassification: expected-denial`,
    );

    expect(parts).toMatchObject({
      cause: analysis,
      causeTitle: null,
      impact: "",
      nextStep: "",
    });
    expect(parts.rest).toMatchObject({ sections: [], preamble: "" });
    // Its sources are still there to check.
    expect(parts.rest.evidenceChecked).toHaveLength(2);
    expect(parts.rest.footer?.modelName).toBe("claude-sonnet-4");
  });

  test("one with steps and no summary or cause", () => {
    const analysis: string =
      "It is the pool.\n\n**Suggested next steps**\n1. Roll back.\n2. Alert on it.";

    expect(read(analysis).cause).toBe(analysis);
    expect(read(analysis).nextStep).toBe("");
  });

  test("one that holds nothing but its heading is shown as it was kept", () => {
    expect(readInsightTriageReport(HEADING).cause).toBe(HEADING);
  });
});

describe("other shapes a model gives a report", () => {
  test("no summary: its root cause, under the title it has there", () => {
    const parts: InsightTriageReportParts = read(
      `**Most likely root cause**\n${ROOT_CAUSE}\n\n**Suggested next steps**\n1. Roll back.`,
    );

    expect(parts).toMatchObject({
      cause: ROOT_CAUSE,
      causeTitle: "Most likely root cause",
      nextStep: "Roll back.",
    });
    expect(parts.rest.sections).toEqual([]);
  });

  test("a second summary, and words before the first, are under Details", () => {
    const parts: InsightTriageReportParts = read(
      `I looked at the traces.\n\n**Summary**\n${SUMMARY}\n\n**Summary**\nIn one word: the pool.`,
    );

    expect(parts.cause).toBe(SUMMARY);
    expect(parts.rest.preamble).toBe("I looked at the traces.");
    expect(parts.rest.summary).toBe("In one word: the pool.");
    expect(titles(parts)).toEqual(["Summary"]);
  });

  test("another language: its headings are read as the English ones are", () => {
    const parts: InsightTriageReportParts = read(
      [
        "**Zusammenfassung**",
        "checkout-api lehnt seit Version 4.2.1 Anfragen ab [C1].",
        "",
        "**Auswirkungen**",
        "- **Benutzer:** 1.240 fehlgeschlagene Anfragen [C1].",
        "- **SLOs:** nicht gemessen.",
        "",
        "**Wahrscheinlichste Grundursache**",
        "Der Pool wurde verkleinert [C2].",
        "",
        "**Vorgeschlagene nächste Schritte**",
        "1. Version 4.2.1 zurücknehmen.",
        "2. Auf Wartezeiten im Pool alarmieren.",
        "",
        "Classification: code-fault",
      ].join("\n"),
    );

    expect(parts).toMatchObject({
      cause: "checkout-api lehnt seit Version 4.2.1 Anfragen ab [C1].",
      causeTitle: null,
      impact: "**Benutzer:** 1.240 fehlgeschlagene Anfragen [C1].",
      nextStep: "Version 4.2.1 zurücknehmen.",
    });
    expect(titles(parts)).toEqual([
      "Auswirkungen",
      "Wahrscheinlichste Grundursache",
      "Vorgeschlagene nächste Schritte",
    ]);
  });

  test("a run a limit stopped keeps the note that says so", () => {
    const note: string =
      "_This investigation stopped at the AI run time limit of 20 minutes. Change it in [Project Settings → AI → Settings → More settings → Run limits](https://oneuptime.example.com/dashboard)._";
    const parts: InsightTriageReportParts = read(
      `**Summary**\n${SUMMARY}\n\nClassification: unknown\n\n${note}`,
    );

    expect(parts.cause).toBe(SUMMARY);
    expect(parts.rest.stopNote).toContain("stopped at the AI run time limit");
  });
});
