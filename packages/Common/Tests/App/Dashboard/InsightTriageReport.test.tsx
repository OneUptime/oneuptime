import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import type { MarkdownInlineReferenceRenderers } from "../../../UI/Components/Markdown.tsx/InlineReferences";

/*
 * AN INSIGHT'S TRIAGE, THE ANSWER FIRST (issue #14343, InsightTriageReport).
 *
 * The likely cause, the measured impact and the first step are on screen at
 * once; the report's other sections, its queries, its model and that it is a
 * first pass wait under Details. A citation is the way there: it opens
 * Details at the query it names. Every piece goes through the safe markdown
 * viewer, as the report is a model's text.
 *
 * react-markdown is mocked in Common jest, so the viewer below stands in for
 * the real pipeline: it records what it was asked to draw and turns "[C#]"
 * into the citation the panel draws.
 */

interface MarkdownViewerProps {
  text: string;
  safeMode?: boolean | undefined;
  inlineReferences?: MarkdownInlineReferenceRenderers | undefined;
}

const markdownViewerMock: MockFunction = getJestMockFunction();
const copyToClipboardMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Clipboard", () => {
  return {
    __esModule: true,
    default: {
      copyToClipboard: (...args: Array<unknown>) => {
        copyToClipboardMock(...args);
        return Promise.resolve(true);
      },
    },
  };
});

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: MarkdownViewerProps): React.ReactElement => {
      markdownViewerMock(props);

      return React.createElement(
        "div",
        {},
        props.text
          .split(/(\[C\d{1,3}\])/g)
          .map((part: string, index: number): React.ReactNode => {
            const id: string | undefined = new RegExp(
              "^\\[(C\\d{1,3})\\]$",
            ).exec(part)?.[1];
            const chip: React.ReactElement | null | undefined = id
              ? props.inlineReferences?.renderCitation?.(id)
              : null;

            return chip ? React.cloneElement(chip, { key: index }) : part;
          }),
      );
    },
  };
});

import InsightTriageReport from "../../../../App/FeatureSet/Dashboard/src/Components/AIInsights/InsightTriageReport";

const REPORT: string = [
  "## 🧠 AI — Automated Root Cause Analysis",
  "",
  "**Summary**",
  "checkout-api refuses requests since release 4.2.1 [C1][C9].",
  "",
  "**Impact**",
  "1,240 of 38,000 requests failed in the last hour [C1].",
  "",
  "**Most likely root cause**",
  "Its pool was cut from 40 connections to 10 [C2].",
  "",
  "**Suggested next steps**",
  "1. Set the pool back to 40.",
  "2. Alert on pool waits.",
  "",
  "Classification: code-fault",
  "",
  "**Evidence checked**",
  "- **[C1]** Failed requests of checkout-api — 214 row(s)",
  "- **[C2]** Pool waits of checkout-api — 60 row(s)",
  "",
  "---",
  "*Investigated automatically by OneUptime AI — read-only, 2 queries run across your own telemetry using claude-sonnet-4. This is an AI-generated first pass; verify before acting.*",
].join("\n");

function renderReport(reportMarkdown: string): void {
  render(
    <InsightTriageReport
      reportMarkdown={reportMarkdown}
      insightId="11111111-1111-4111-8111-111111111111"
    />,
  );
}

function details(): HTMLElement {
  return screen.getByTestId("ai-triage-details");
}

function toggle(): HTMLElement {
  return screen.getByRole("button", { name: "Details" });
}

afterEach(() => {
  cleanup();
  markdownViewerMock.mockReset();
  copyToClipboardMock.mockReset();
});

describe("an insight's triage", () => {
  test("shows the cause, the impact and the first step, in this order", () => {
    renderReport(REPORT);

    expect(screen.getByTestId("ai-triage-cause")).toHaveTextContent(
      "checkout-api refuses requests since release 4.2.1 C1[C9].",
    );
    expect(screen.getByTestId("ai-triage-impact")).toHaveTextContent(
      "Impact1,240 of 38,000 requests failed in the last hour C1.",
    );
    expect(screen.getByTestId("ai-triage-next-step")).toHaveTextContent(
      "Next stepSet the pool back to 40.",
    );

    for (const id of [
      "ai-triage-cause",
      "ai-triage-impact",
      "ai-triage-next-step",
    ]) {
      expect(screen.getByTestId(id)).toBeVisible();
    }

    expect(
      screen
        .getByTestId("ai-triage-cause")
        .compareDocumentPosition(screen.getByTestId("ai-triage-impact")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen
        .getByTestId("ai-triage-impact")
        .compareDocumentPosition(screen.getByTestId("ai-triage-next-step")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("folds what backs it up under Details, which says whether it is open", () => {
    renderReport(REPORT);

    expect(toggle()).toHaveAttribute("aria-expanded", "false");
    expect(toggle()).toHaveAttribute("aria-controls", details().id);
    expect(details()).not.toBeVisible();

    fireEvent.click(toggle());

    expect(toggle()).toHaveAttribute("aria-expanded", "true");
    expect(details()).toBeVisible();

    const headings: Array<string> = within(details())
      .getAllByRole("heading", { level: 3 })
      .map((heading: HTMLElement): string => {
        return heading.textContent || "";
      });

    expect(headings).toEqual([
      "Most likely root cause",
      "Suggested next steps",
      "Evidence checked",
    ]);
    expect(details()).toHaveTextContent("2. Alert on pool waits.");
    expect(details()).toHaveTextContent("Pool waits of checkout-api60 rows");
    expect(details()).toHaveTextContent("2 telemetry queries");
    expect(details()).toHaveTextContent("Model claude-sonnet-4");
    expect(details()).toHaveTextContent(
      "Read-only — nothing in your systems was changed",
    );
    expect(details()).toHaveTextContent(
      "AI-generated first pass — verify before acting.",
    );

    fireEvent.click(toggle());

    expect(details()).not.toBeVisible();
  });

  test("a citation opens Details at the query it names", async () => {
    renderReport(REPORT);

    fireEvent.click(
      within(screen.getByTestId("ai-triage-impact")).getByRole("button", {
        name: "Citation C1: Failed requests of checkout-api",
      }),
    );

    const query: HTMLElement = within(details())
      .getByText("Failed requests of checkout-api")
      .closest("li") as HTMLElement;

    expect(details()).toBeVisible();
    await waitFor(() => {
      expect(query).toHaveFocus();
    });

    // From inside Details it leads there as well.
    fireEvent.click(
      within(details()).getByRole("button", {
        name: "Citation C2: Pool waits of checkout-api",
      }),
    );

    await waitFor(() => {
      expect(
        within(details()).getByText("Pool waits of checkout-api").closest("li"),
      ).toHaveFocus();
    });
  });

  test("the heading and the verdict's line of the report are not on the page", () => {
    renderReport(REPORT);
    fireEvent.click(toggle());

    expect(document.body).not.toHaveTextContent("Automated Root Cause");
    expect(document.body).not.toHaveTextContent("Classification");
  });

  test("Copy report copies it as it was kept", async () => {
    renderReport(REPORT);
    fireEvent.click(toggle());
    fireEvent.click(screen.getByRole("button", { name: "Copy report" }));

    await waitFor(() => {
      expect(copyToClipboardMock).toHaveBeenCalledWith(REPORT);
    });
  });

  test("every piece is drawn safely, whatever the model was made to write", () => {
    const image: string = "![the pool](https://example.com/p.png)";
    const link: string = "[the fix](https://example.com/fix)";

    renderReport(
      [
        `Before all: ${link}`,
        `**Summary**\nThe pool ${image} ${link}`,
        `**Impact**\n12 requests ${image}`,
        `**Evidence**\n- ${image}`,
        `**Ruled out**\n- **Traffic:** ${link}`,
        `**Suggested next steps**\n1. ${link}\n2. ${image}`,
      ].join("\n\n"),
    );

    const drawn: Array<MarkdownViewerProps> = markdownViewerMock.mock.calls.map(
      (call: Array<unknown>): MarkdownViewerProps => {
        return call[0] as MarkdownViewerProps;
      },
    );

    expect(drawn.length).toBeGreaterThanOrEqual(8);
    for (const viewer of drawn) {
      expect(viewer.safeMode).toBe(true);
    }
    expect(document.querySelectorAll("img, a")).toHaveLength(0);
  });

  test("a report without headings, queries or a footer: whole, and Details still says what it is", () => {
    renderReport("The gateway refuses expired sessions on purpose.");

    expect(screen.getByTestId("ai-triage-cause")).toHaveTextContent(
      /^The gateway refuses expired sessions on purpose\.$/,
    );
    expect(screen.queryByTestId("ai-triage-impact")).toBeNull();
    expect(screen.queryByTestId("ai-triage-next-step")).toBeNull();

    fireEvent.click(toggle());

    expect(within(details()).queryByRole("heading")).toBeNull();
    expect(details()).toHaveTextContent(
      "AI-generated first pass — verify before acting.",
    );
    expect(details()).not.toHaveTextContent("telemetry quer");
  });

  test("a cause without a summary stands under the title it has in the report", () => {
    renderReport("**Root cause:** the pool is too small.");

    expect(
      within(screen.getByTestId("ai-triage-cause")).getByRole("heading"),
    ).toHaveTextContent("Root cause");
    expect(screen.getByTestId("ai-triage-cause")).toHaveTextContent(
      "the pool is too small.",
    );
  });
});
