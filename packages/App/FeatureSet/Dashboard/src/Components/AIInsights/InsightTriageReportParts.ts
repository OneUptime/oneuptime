import { getImpactLineMarkdown } from "../AI/InvestigationReport/InvestigationReportView";
import {
  getCitationMarkerRegex,
  InvestigationImpactLine,
  InvestigationReportSection,
  InvestigationReportSectionKind,
  MAX_IMPACT_LINES_SHOWN,
  ParsedInvestigationReport,
  parseImpactLines,
  parseInvestigationReport,
} from "Common/Utils/AI/InvestigationReport";

/*
 * What a reader opens a finding for, taken out of its triage's report
 * (issue #14343): the likely cause, what it affects when that was measured,
 * and the first thing to do. Everything is still Markdown, citations and
 * all, as OneUptime AI wrote it.
 */
export interface InsightTriageReportParts {
  /*
   * The report's summary; its root cause, under the title it has there, when
   * it has no summary; and all of a report that has neither: one without
   * headings cannot be split.
   */
  cause: string;
  causeTitle: string | null;
  // "" when the report measured no impact.
  impact: string;
  // "" when the report names no step.
  nextStep: string;
  // The report without what is shown whole above: what waits under Details.
  rest: ParsedInvestigationReport;
}

interface ShownPart {
  markdown: string;
  // Whether that is all the section says, so Details need not say it again.
  isWhole: boolean;
}

const NOTHING_SHOWN: ShownPart = { markdown: "", isWhole: false };

/*
 * The line a triage ends with for OneUptime to act on, "Classification:
 * code-fault". The page says the verdict as a badge.
 */
const VERDICT_LINE: RegExp =
  /^[\s*_`]*classification[\s*_`]*[:=][\s*_`]*(?:code-fault|user-error|expected-denial|infrastructure|unknown)[\s*_`.]*$/i;

function withoutVerdictLine(markdown: string): string {
  return markdown
    .split("\n")
    .filter((line: string): boolean => {
      return !VERDICT_LINE.test(line);
    })
    .join("\n");
}

const NUMBER: RegExp = /\p{N}/u;
const NOT_MEASURED: RegExp = /^\W*not measured/i;

/*
 * Whether an impact was measured: it says a number, its citations aside.
 * "Not measured: checkout sent no traces for 24 hours" says why there is
 * none.
 */
function isMeasured(markdown: string): boolean {
  const words: string = markdown.replace(getCitationMarkerRegex(), "");

  return NUMBER.test(words) && !NOT_MEASURED.test(words);
}

// The lines of an Impact section that say a number, or all of one that is no list.
function getMeasuredImpact(markdown: string): ShownPart {
  const lines: Array<InvestigationImpactLine> = parseImpactLines(markdown);

  if (lines.length === 0) {
    return isMeasured(markdown) ? { markdown, isWhole: true } : NOTHING_SHOWN;
  }

  const measured: Array<InvestigationImpactLine> = lines.filter(
    (line: InvestigationImpactLine): boolean => {
      return isMeasured(line.textMarkdown);
    },
  );

  return {
    markdown: measured
      .map((line: InvestigationImpactLine): string => {
        return `${measured.length > 1 ? "- " : ""}${getImpactLineMarkdown(line)}`;
      })
      .join("\n"),
    isWhole:
      measured.length === lines.length && lines.length < MAX_IMPACT_LINES_SHOWN,
  };
}

// "- ", "* ", "+ " or "1. " opens an item of a list.
const LIST_ITEM_START: RegExp = /^ {0,3}(?:[-*+]|\d{1,3}[.)])[ \t]+/;

function getIndent(line: string): number {
  return line.length - line.trimStart().length;
}

/*
 * The first item of a list of steps, with the lines, the commands and the
 * smaller list that belong to it. All of a section that is no list.
 */
function getFirstStep(markdown: string): ShownPart {
  const lines: Array<string> = markdown.split("\n");
  const marker: string | undefined = LIST_ITEM_START.exec(lines[0]!)?.[0];

  if (!marker) {
    return { markdown, isWhole: true };
  }

  const nextItem: number = lines.findIndex(
    (line: string, index: number): boolean => {
      return (
        index > 0 &&
        getIndent(line) < marker.length &&
        LIST_ITEM_START.test(line)
      );
    },
  );

  return {
    markdown: lines
      .slice(0, nextItem === -1 ? lines.length : nextItem)
      .map((line: string, index: number): string => {
        return line.slice(
          index === 0
            ? marker.length
            : Math.min(getIndent(line), marker.length),
        );
      })
      .join("\n")
      .trim(),
    isWhole: nextItem === -1,
  };
}

export function readInsightTriageReport(
  markdown: string,
): InsightTriageReportParts {
  const report: ParsedInvestigationReport = parseInvestigationReport(
    withoutVerdictLine(markdown),
  );
  const firstOfKind: (
    kind: InvestigationReportSectionKind,
  ) => InvestigationReportSection | undefined = (
    kind: InvestigationReportSectionKind,
  ): InvestigationReportSection | undefined => {
    return report.sections.find(
      (section: InvestigationReportSection): boolean => {
        return section.kind === kind;
      },
    );
  };
  const summary: InvestigationReportSection | undefined = firstOfKind(
    InvestigationReportSectionKind.Summary,
  );
  const cause: InvestigationReportSection | undefined =
    summary || firstOfKind(InvestigationReportSectionKind.RootCause);

  if (!cause) {
    return {
      cause: report.bodyMarkdown || markdown,
      causeTitle: null,
      impact: "",
      nextStep: "",
      rest: { ...report, isStructured: true, preamble: "", sections: [] },
    };
  }

  const impactSection: InvestigationReportSection | undefined = firstOfKind(
    InvestigationReportSectionKind.Impact,
  );
  const stepsSection: InvestigationReportSection | undefined = firstOfKind(
    InvestigationReportSectionKind.NextSteps,
  );
  const impact: ShownPart = impactSection
    ? getMeasuredImpact(impactSection.markdown)
    : NOTHING_SHOWN;
  const nextStep: ShownPart = stepsSection
    ? getFirstStep(stepsSection.markdown)
    : NOTHING_SHOWN;
  const sections: Array<InvestigationReportSection> = report.sections.filter(
    (section: InvestigationReportSection): boolean => {
      return !(
        section === cause ||
        (section === impactSection && impact.isWhole) ||
        (section === stepsSection && nextStep.isWhole)
      );
    },
  );

  return {
    cause: cause.markdown,
    causeTitle: summary ? null : cause.title,
    impact: impact.markdown,
    nextStep: nextStep.markdown,
    rest: {
      ...report,
      sections,
      // The report's view draws the first summary it is given by this field.
      summary: sections.find((section: InvestigationReportSection): boolean => {
        return section.kind === InvestigationReportSectionKind.Summary;
      })?.markdown,
    },
  };
}
