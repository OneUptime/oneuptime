import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { SpyInstance } from "jest-mock";
import * as React from "react";
import CompactStackTrace from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/CompactStackTrace";
import Clipboard from "../../../UI/Utils/Clipboard";
import { findNestedControls } from "../../Helpers/NestedControls";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

const SAMPLE_TRACE: string = [
  "BadDataException: Metric query is empty",
  "    at monitorMetric (/usr/src/app/Jobs/Monitor.ts:2825:11)",
  "    at processJob (/usr/src/app/Jobs/Worker.ts:1081:15)",
].join("\n");

afterEach(() => {
  cleanup();
});

describe("CompactStackTrace", () => {
  test("renders summary with line count, normalizes escaped newlines, and keeps exact text inside <pre dir='ltr'>", () => {
    const escapedTrace: string = SAMPLE_TRACE.replace(/\n/g, "\\n");

    const { container } = render(
      <CompactStackTrace
        stackTrace={escapedTrace}
        dataTestId="compact-stack-trace"
      />,
    );

    const details: HTMLElement = screen.getByTestId("compact-stack-trace");
    expect(details).toHaveTextContent("Stack trace");
    expect(details).toHaveTextContent("3 lines");

    const pre: HTMLPreElement | null = details.querySelector("pre");
    expect(pre).not.toBeNull();
    expect(pre).toHaveAttribute("dir", "ltr");
    expect(pre!.textContent!.split("\n")).toEqual(SAMPLE_TRACE.split("\n"));
    expect(findNestedControls(container)).toEqual([]);
  });

  test("uses singular line count when the stack trace has one non-empty line", () => {
    render(
      <CompactStackTrace
        stackTrace="Error: single line"
        dataTestId="compact-stack-trace"
      />,
    );

    const details: HTMLElement = screen.getByTestId("compact-stack-trace");
    expect(details).toHaveTextContent("1 line");
    expect(details).not.toHaveTextContent("1 lines");
  });

  test("copies the normalized stack trace to the clipboard", () => {
    const copySpy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    try {
      render(
        <CompactStackTrace
          stackTrace={SAMPLE_TRACE.replace(/\n/g, "\\n")}
          dataTestId="compact-stack-trace"
        />,
      );

      const copyButton: HTMLElement = screen.getByRole("button", {
        name: "Copy stack trace",
      });
      fireEvent.click(copyButton);

      expect(copySpy).toHaveBeenCalledTimes(1);
      expect(copySpy).toHaveBeenCalledWith(SAMPLE_TRACE);
    } finally {
      copySpy.mockRestore();
    }
  });

  test("applies muted summary tone when isMuted is true", () => {
    render(
      <CompactStackTrace
        stackTrace={SAMPLE_TRACE}
        isMuted={true}
        dataTestId="compact-stack-trace"
      />,
    );

    const summary: HTMLElement | null = screen
      .getByTestId("compact-stack-trace")
      .querySelector("summary");
    expect(summary).toHaveClass("text-gray-600");
  });
});
