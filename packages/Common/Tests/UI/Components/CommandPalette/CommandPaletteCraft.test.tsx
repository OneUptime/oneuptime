import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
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
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import IconProp from "../../../../Types/Icon/IconProp";
import CommandPalette from "../../../../UI/Components/CommandPalette/CommandPalette";
import {
  PaletteCommand,
  PaletteSearchProvider,
  PaletteSearchResult,
} from "../../../../UI/Components/CommandPalette/Types";

beforeAll(() => {
  Element.prototype.scrollIntoView = (): void => {};
});

beforeEach(() => {
  jest.useFakeTimers();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
});

function makeCommand(
  id: string,
  title: string,
  extra?: Partial<PaletteCommand>,
): PaletteCommand {
  return {
    id: id,
    title: title,
    category: "Navigate",
    icon: IconProp.Globe,
    onSelect: getJestMockFunction(),
    ...extra,
  };
}

describe("CommandPalette craft (#11990)", () => {
  test("drag-safe backdrop: pressing inside panel and releasing outside does NOT close; pressing outside and releasing inside does NOT close; clean backdrop click closes", () => {
    const onClose: MockFunction = getJestMockFunction();

    render(
      <CommandPalette
        isOpen={true}
        onClose={onClose}
        commands={[makeCommand("monitors", "Monitors")]}
      />,
    );

    const panel: HTMLElement = screen.getByTestId("command-palette-panel");
    const backdrop: HTMLElement = panel.parentElement as HTMLElement;
    const input: HTMLElement = screen.getByTestId("command-palette-input");

    // Drag starting inside the panel and ending on the backdrop
    fireEvent.mouseDown(input);
    fireEvent.mouseUp(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).not.toHaveBeenCalled();

    // Drag starting on the backdrop and ending inside the panel
    fireEvent.mouseDown(backdrop);
    fireEvent.mouseUp(input);
    fireEvent.click(backdrop);
    expect(onClose).not.toHaveBeenCalled();

    // Clean click on the backdrop
    fireEvent.mouseDown(backdrop);
    fireEvent.mouseUp(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test("Tab and Shift+Tab trap focus inside the command palette panel", () => {
    render(
      <div>
        <button type="button">Outside before</button>
        <CommandPalette
          isOpen={true}
          onClose={getJestMockFunction()}
          commands={[makeCommand("monitors", "Monitors")]}
        />
        <button type="button">Outside after</button>
      </div>,
    );

    const input: HTMLElement = screen.getByTestId("command-palette-input");
    fireEvent.change(input, { target: { value: "mon" } });
    const clearButton: HTMLElement = screen.getByTestId(
      "command-palette-clear",
    );

    // Focus input (first focusable): Shift+Tab wraps backward to clear button (last focusable)
    input.focus();
    expect(input).toHaveFocus();

    fireEvent.keyDown(input, { key: "Tab", shiftKey: true });
    expect(clearButton).toHaveFocus();

    // Tab from clear button (last focusable) wraps forward back to input (first focusable)
    fireEvent.keyDown(clearButton, { key: "Tab" });
    expect(input).toHaveFocus();

    // When query is empty (only input is focusable), Tab stays trapped on input
    fireEvent.change(input, { target: { value: "" } });
    fireEvent.keyDown(input, { key: "Tab" });
    expect(input).toHaveFocus();
  });

  test("inline Clear button appears when query is non-empty, clears the input and keeps focus in input", () => {
    render(
      <CommandPalette
        isOpen={true}
        onClose={getJestMockFunction()}
        commands={[
          makeCommand("monitors", "Monitors"),
          makeCommand("incidents", "Incidents"),
        ]}
      />,
    );

    const input: HTMLInputElement = screen.getByTestId(
      "command-palette-input",
    ) as HTMLInputElement;

    expect(screen.queryByTestId("command-palette-clear")).toBeNull();

    fireEvent.change(input, { target: { value: "inc" } });
    const clearButton: HTMLElement = screen.getByTestId(
      "command-palette-clear",
    );
    expect(clearButton).toBeInTheDocument();

    fireEvent.click(clearButton);
    expect(input.value).toBe("");
    expect(input).toHaveFocus();
    expect(screen.queryByTestId("command-palette-clear")).toBeNull();
  });

  test("Ctrl+N and Ctrl+P move selection through results alongside Arrow keys", () => {
    render(
      <CommandPalette
        isOpen={true}
        onClose={getJestMockFunction()}
        commands={[
          makeCommand("monitors", "Monitors"),
          makeCommand("incidents", "Incidents"),
          makeCommand("alerts", "Alerts"),
        ]}
      />,
    );

    const input: HTMLElement = screen.getByTestId("command-palette-input");

    expect(
      screen.getByTestId("command-palette-option-monitors"),
    ).toHaveAttribute("aria-selected", "true");

    fireEvent.keyDown(input, { key: "n", ctrlKey: true });
    expect(
      screen.getByTestId("command-palette-option-incidents"),
    ).toHaveAttribute("aria-selected", "true");

    fireEvent.keyDown(input, { key: "n", ctrlKey: true });
    expect(screen.getByTestId("command-palette-option-alerts")).toHaveAttribute(
      "aria-selected",
      "true",
    );

    fireEvent.keyDown(input, { key: "p", ctrlKey: true });
    expect(
      screen.getByTestId("command-palette-option-incidents"),
    ).toHaveAttribute("aria-selected", "true");
  });

  test("Cmd/Ctrl+Enter opens matched item in a new tab and footer hint tracks onOpenInNewTab", () => {
    const onSelectMonitors: MockFunction = getJestMockFunction();
    const onOpenMonitorsNewTab: MockFunction = getJestMockFunction();
    const onSelectTheme: MockFunction = getJestMockFunction();
    const onClose: MockFunction = getJestMockFunction();

    render(
      <CommandPalette
        isOpen={true}
        onClose={onClose}
        commands={[
          makeCommand("monitors", "Monitors", {
            onSelect: onSelectMonitors,
            onOpenInNewTab: onOpenMonitorsNewTab,
          }),
          makeCommand("theme", "Toggle Theme", {
            onSelect: onSelectTheme,
          }),
        ]}
      />,
    );

    const input: HTMLElement = screen.getByTestId("command-palette-input");

    // Active item is Monitors (supports new tab) -> hint visible
    expect(
      screen.getByTestId("command-palette-new-tab-hint"),
    ).toBeInTheDocument();

    // Move to Toggle Theme (no onOpenInNewTab) -> hint hidden
    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(screen.queryByTestId("command-palette-new-tab-hint")).toBeNull();

    // Move back to Monitors and press Ctrl+Enter
    fireEvent.keyDown(input, { key: "ArrowUp" });
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });

    expect(onOpenMonitorsNewTab).toHaveBeenCalledTimes(1);
    expect(onSelectMonitors).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test("async provider search shows a single inline spinner without mounting empty provider sections and respects recentCommandId", async () => {
    let resolveSearch!: (results: Array<PaletteSearchResult>) => void;
    const onSelectResult: MockFunction = getJestMockFunction();
    const onClose: MockFunction = getJestMockFunction();

    const provider: PaletteSearchProvider = {
      id: "monitors",
      sectionTitle: "Monitors",
      search: (): Promise<Array<PaletteSearchResult>> => {
        return new Promise<Array<PaletteSearchResult>>(
          (resolve: (results: Array<PaletteSearchResult>) => void) => {
            resolveSearch = resolve;
          },
        );
      },
    };

    const storageKey: string = "test-palette-recents";

    render(
      <CommandPalette
        isOpen={true}
        onClose={onClose}
        recentStorageKey={storageKey}
        commands={[makeCommand("home", "Home")]}
        searchProviders={[provider]}
      />,
    );

    const input: HTMLElement = screen.getByTestId("command-palette-input");
    fireEvent.change(input, { target: { value: "checkout" } });

    act(() => {
      jest.advanceTimersByTime(250);
    });

    // Single inline spinner shown; no per-provider pulsing section header
    expect(screen.getByTestId("command-palette-searching")).toBeInTheDocument();
    expect(
      screen.queryByTestId("command-palette-section-pending-monitors"),
    ).toBeNull();

    await act(async () => {
      resolveSearch([
        {
          id: "monitor-1",
          title: "Checkout API",
          icon: IconProp.AltGlobe,
          recentCommandId: "recent-record-monitor-1",
          onSelect: onSelectResult,
        },
      ]);
      await Promise.resolve();
    });

    expect(screen.queryByTestId("command-palette-searching")).toBeNull();
    const row: HTMLElement = screen.getByTestId(
      "command-palette-option-monitors-monitor-1",
    );
    fireEvent.click(row);

    expect(onSelectResult).toHaveBeenCalledTimes(1);
    expect(
      JSON.parse(window.localStorage.getItem(storageKey) || "[]"),
    ).toContain("recent-record-monitor-1");
  });
});
