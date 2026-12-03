import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import DataTableWidget, {
  INITIAL_VISIBLE_ROWS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/Widgets/DataTableWidget";
import { AIChatWidget, AIChatWidgetType } from "../../../Types/AI/AIChatTypes";
import { JSONObject } from "../../../Types/JSON";

type WriteTextMock = ReturnType<
  typeof jest.fn<(text: string) => Promise<void>>
>;

function installClipboard(writeText: WriteTextMock | undefined): void {
  Object.defineProperty(navigator, "clipboard", {
    value: writeText ? { writeText } : undefined,
    configurable: true,
  });
}

function buildTableWidget(rowCount: number): AIChatWidget {
  const rows: Array<JSONObject> = [];
  for (let i: number = 1; i <= rowCount; i++) {
    rows.push({
      service: i === 2 ? 'billing, "core"' : `service-${i}`,
      errors: i * 10,
      note: i === 3 ? null : `ok-${i}`,
    });
  }

  return {
    id: "widget-table-1",
    type: AIChatWidgetType.Table,
    title: "Service errors",
    data: {
      columns: [
        { key: "service", title: "Service" },
        { key: "errors", title: "Errors", type: "number" },
        { key: "note", title: "Note" },
      ],
      rows,
    },
  };
}

beforeEach(() => {
  jest.useFakeTimers();
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  installClipboard(undefined);
});

describe("DataTableWidget expand toggle & Copy CSV", () => {
  test("toggles between the initial 25-row preview and all N rows", () => {
    render(<DataTableWidget widget={buildTableWidget(30)} />);

    expect(screen.getAllByRole("row")).toHaveLength(INITIAL_VISIBLE_ROWS + 1);
    expect(screen.getByText("Showing 25 of 30 rows.")).toBeInTheDocument();

    const toggle: HTMLElement = screen.getByTestId("ai-chat-table-toggle-rows");
    expect(toggle).toHaveTextContent("Show all 30 rows");
    expect(toggle).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(toggle);

    expect(screen.getAllByRole("row")).toHaveLength(31);
    expect(screen.getByText("Showing all 30 rows.")).toBeInTheDocument();
    expect(toggle).toHaveTextContent("Show fewer");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("service-30")).toBeInTheDocument();

    fireEvent.click(toggle);

    expect(screen.getAllByRole("row")).toHaveLength(INITIAL_VISIBLE_ROWS + 1);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("service-30")).not.toBeInTheDocument();
  });

  test("Copy CSV copies every row (even when collapsed) with RFC-4180 escaping via Clipboard", async () => {
    const writeText: WriteTextMock = jest.fn<(text: string) => Promise<void>>(
      async (): Promise<void> => {},
    );
    installClipboard(writeText);

    render(<DataTableWidget widget={buildTableWidget(30)} />);

    const copyButton: HTMLElement = screen.getByTestId(
      "ai-chat-table-copy-csv",
    );
    expect(copyButton).toHaveTextContent("Copy CSV");

    await act(async () => {
      fireEvent.click(copyButton);
    });

    expect(writeText).toHaveBeenCalledTimes(1);
    const csv: string = writeText.mock.calls[0]![0];
    const lines: Array<string> = csv.split("\n");
    expect(lines).toHaveLength(31);
    expect(lines[0]).toBe("Service,Errors,Note");
    expect(lines[1]).toBe("service-1,10,ok-1");
    expect(lines[2]).toBe('"billing, ""core""",20,ok-2');
    expect(lines[3]).toBe("service-3,30,");
    expect(lines[30]).toBe("service-30,300,ok-30");

    expect(copyButton).toHaveTextContent("Copied");
    expect(copyButton).toHaveAttribute("data-copy-state", "copied");
  });

  test("does not show the expand toggle when rows are within the 25-row threshold, while keeping Copy CSV", () => {
    render(<DataTableWidget widget={buildTableWidget(5)} />);

    expect(
      screen.queryByTestId("ai-chat-table-toggle-rows"),
    ).not.toBeInTheDocument();
    expect(screen.getByText("5 rows")).toBeInTheDocument();
    expect(screen.getByTestId("ai-chat-table-copy-csv")).toBeInTheDocument();
  });
});
