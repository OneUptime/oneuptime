import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import TelemetryViewer from "../../../../UI/Components/TelemetryViewer/TelemetryViewer";
import { TELEMETRY_SHORTCUTS_HELP_TEST_ID } from "../../../../UI/Components/TelemetryViewer/components/TelemetryKeyboardShortcutsHelp";
import {
  LIVE_PAUSED_BANNER_TEST_ID,
  LIVE_RESUME_BUTTON_TEST_ID,
} from "../../../../UI/Components/TelemetryViewer/components/TelemetryLivePausedBanner";
import TimeRange from "../../../../Types/Time/TimeRange";

interface RowItem {
  id: string;
  label: string;
}

const ITEMS: Array<RowItem> = [
  { id: "r1", label: "First span" },
  { id: "r2", label: "Second span" },
  { id: "r3", label: "Third span" },
];

describe("TelemetryViewer keyboard shortcuts and smart live ergonomics", () => {
  afterEach(() => {
    cleanup();
  });

  test("wires /, j/k, Escape, r, and ? shortcuts and respects open modal dialogs", () => {
    const onRefresh: () => void = jest.fn();

    render(
      <TelemetryViewer<RowItem>
        items={ITEMS}
        isLoading={false}
        renderRow={(item: RowItem) => {
          return <div>{item.label}</div>;
        }}
        getRowKey={(item: RowItem) => {
          return item.id;
        }}
        searchValue=""
        onSearchChange={jest.fn()}
        onSearchSubmit={jest.fn()}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={jest.fn()}
        onRefresh={onRefresh}
        page={1}
        pageSize={50}
        totalCount={ITEMS.length}
        onPageChange={jest.fn()}
        onPageSizeChange={jest.fn()}
      />,
    );

    const searchInput: HTMLElement = screen.getByRole("textbox");

    // `/` focuses search input
    fireEvent.keyDown(document, { key: "/" });
    expect(document.activeElement).toBe(searchInput);

    // Shortcuts stand down while typing inside the search input
    fireEvent.keyDown(searchInput, { key: "r" });
    expect(onRefresh).not.toHaveBeenCalled();

    // Blur search input -> `r` refreshes, `j`/`k` focus rows, `Escape` clears row focus
    searchInput.blur();
    fireEvent.keyDown(document, { key: "r" });
    expect(onRefresh).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(document, { key: "j" });
    expect(screen.getByText("First span").closest("li")).toHaveAttribute(
      "data-focused",
      "true",
    );

    fireEvent.keyDown(document, { key: "j" });
    expect(screen.getByText("Second span").closest("li")).toHaveAttribute(
      "data-focused",
      "true",
    );

    fireEvent.keyDown(document, { key: "k" });
    expect(screen.getByText("First span").closest("li")).toHaveAttribute(
      "data-focused",
      "true",
    );

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.getByText("First span").closest("li")).not.toHaveAttribute(
      "data-focused",
    );

    // `?` toggles the shortcuts help popover
    expect(screen.queryByTestId(TELEMETRY_SHORTCUTS_HELP_TEST_ID)).toBeNull();
    fireEvent.keyDown(document, { key: "?" });
    expect(
      screen.getByTestId(TELEMETRY_SHORTCUTS_HELP_TEST_ID),
    ).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "?" });
    expect(screen.queryByTestId(TELEMETRY_SHORTCUTS_HELP_TEST_ID)).toBeNull();

    // Open modal dialog blocks all single-key explorer shortcuts
    const modal: HTMLDivElement = document.createElement("div");
    modal.setAttribute("role", "dialog");
    modal.setAttribute("aria-modal", "true");
    document.body.appendChild(modal);

    fireEvent.keyDown(document, { key: "r" });
    fireEvent.keyDown(document, { key: "?" });
    fireEvent.keyDown(document, { key: "/" });
    expect(onRefresh).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId(TELEMETRY_SHORTCUTS_HELP_TEST_ID)).toBeNull();
    expect(document.activeElement).not.toBe(searchInput);

    document.body.removeChild(modal);
  });

  test("unifies Live button states (Live / Live · 10s / Paused) and renders auto-paused banner and pinned details", () => {
    const onToggle: (next: boolean) => void = jest.fn();
    const onResume: () => void = jest.fn();
    const updatedAt: Date = new Date("2026-09-28T12:00:00.000Z");

    const { rerender } = render(
      <TelemetryViewer<RowItem>
        items={ITEMS}
        isLoading={false}
        searchValue=""
        onSearchChange={jest.fn()}
        onSearchSubmit={jest.fn()}
        renderRow={(item: RowItem) => {
          return <div>{item.label}</div>;
        }}
        getRowKey={(item: RowItem) => {
          return item.id;
        }}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={jest.fn()}
        live={{
          isLive: false,
          onToggle,
        }}
        page={1}
        pageSize={50}
        totalCount={ITEMS.length}
        onPageChange={jest.fn()}
        onPageSizeChange={jest.fn()}
      />,
    );

    // Idle state says "Live" (never "Paused")
    const idleButton: HTMLElement = screen.getByRole("button", {
      name: "Live",
    });
    expect(idleButton).toHaveAttribute("data-live-state", "idle");
    expect(screen.queryByTestId(LIVE_PAUSED_BANNER_TEST_ID)).toBeNull();

    // Active streaming state says "Live · 10s" and includes last-updated tooltip
    rerender(
      <TelemetryViewer<RowItem>
        items={ITEMS}
        isLoading={false}
        searchValue=""
        onSearchChange={jest.fn()}
        onSearchSubmit={jest.fn()}
        renderRow={(item: RowItem) => {
          return <div>{item.label}</div>;
        }}
        getRowKey={(item: RowItem) => {
          return item.id;
        }}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={jest.fn()}
        live={{
          isLive: true,
          isAutoPaused: false,
          pollIntervalMs: 10000,
          lastUpdatedAt: updatedAt,
          onToggle,
        }}
        page={1}
        pageSize={50}
        totalCount={ITEMS.length}
        onPageChange={jest.fn()}
        onPageSizeChange={jest.fn()}
      />,
    );

    const activeButton: HTMLElement = screen.getByRole("button", {
      name: "Live · 10s",
    });
    expect(activeButton).toHaveAttribute("data-live-state", "live");
    expect(activeButton.getAttribute("title")).toContain("Last updated:");

    // Auto-paused while inspecting shows "Paused", inline banner with Resume button, and pinnedDetailContent
    rerender(
      <TelemetryViewer<RowItem>
        items={ITEMS}
        isLoading={false}
        searchValue=""
        onSearchChange={jest.fn()}
        onSearchSubmit={jest.fn()}
        renderRow={(item: RowItem) => {
          return <div>{item.label}</div>;
        }}
        getRowKey={(item: RowItem) => {
          return item.id;
        }}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={jest.fn()}
        isInspecting={true}
        pinnedDetailContent={
          <div data-testid="pinned-detail-slot">Pinned span details</div>
        }
        live={{
          isLive: true,
          isAutoPaused: true,
          pollIntervalMs: 10000,
          lastUpdatedAt: updatedAt,
          onToggle,
          onResume,
        }}
        page={1}
        pageSize={50}
        totalCount={ITEMS.length}
        onPageChange={jest.fn()}
        onPageSizeChange={jest.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: "Paused" })).toHaveAttribute(
      "data-live-state",
      "paused",
    );
    expect(screen.getByTestId(LIVE_PAUSED_BANNER_TEST_ID)).toBeInTheDocument();
    expect(
      screen.getByText("Live paused while inspecting"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("pinned-detail-slot")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId(LIVE_RESUME_BUTTON_TEST_ID));
    expect(onResume).toHaveBeenCalledTimes(1);
  });
});
