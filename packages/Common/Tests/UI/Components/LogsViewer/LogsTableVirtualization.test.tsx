import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import Log from "../../../../Models/AnalyticsModels/Log";
import LogSeverity from "../../../../Types/Log/LogSeverity";
import LogsTable, {
  computeLogsTableVirtualWindow,
  LOGS_TABLE_BOTTOM_SPACER_TEST_ID,
  LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX,
  LOGS_TABLE_OVERSCAN_ROWS,
  LOGS_TABLE_TOP_SPACER_TEST_ID,
  LOGS_TABLE_VIRTUALIZATION_THRESHOLD,
  LogsTableRow,
  LogsTableVirtualWindow,
} from "../../../../UI/Components/LogsViewer/components/LogsTable";

function makeLogs(count: number): Array<Log> {
  const logs: Array<Log> = [];
  for (let i: number = 0; i < count; i++) {
    const log: Log = new Log();
    (log as unknown as { id: string }).id = `log-${i}`;
    log.body = `Log entry message #${i}`;
    log.severityText = LogSeverity.Information;
    log.time = new Date(1_700_000_000_000 + i * 1000);
    logs.push(log);
  }
  return logs;
}

describe("computeLogsTableVirtualWindow", () => {
  test("does not virtualize at or below threshold or with zero viewport height", () => {
    const below: LogsTableVirtualWindow = computeLogsTableVirtualWindow({
      totalCount: LOGS_TABLE_VIRTUALIZATION_THRESHOLD,
      scrollOffsetPx: 0,
      viewportHeightPx: 440,
    });
    expect(below.isVirtualized).toBe(false);
    expect(below.startIndex).toBe(0);
    expect(below.endIndex).toBe(LOGS_TABLE_VIRTUALIZATION_THRESHOLD);
    expect(below.topSpacerHeightPx).toBe(0);
    expect(below.bottomSpacerHeightPx).toBe(0);

    const zeroHeight: LogsTableVirtualWindow = computeLogsTableVirtualWindow({
      totalCount: 500,
      scrollOffsetPx: 0,
      viewportHeightPx: 0,
    });
    expect(zeroHeight.isVirtualized).toBe(false);
    expect(zeroHeight.endIndex).toBe(500);
  });

  test("windows rows with overscan and matching top/bottom spacer heights", () => {
    // 500 rows, 440px viewport (10 visible rows), scrolled to row 100 (4400px).
    const win: LogsTableVirtualWindow = computeLogsTableVirtualWindow({
      totalCount: 500,
      scrollOffsetPx: 100 * LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX,
      viewportHeightPx: 10 * LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX,
    });

    expect(win.isVirtualized).toBe(true);
    expect(win.startIndex).toBe(100 - LOGS_TABLE_OVERSCAN_ROWS);
    expect(win.endIndex).toBe(110 + LOGS_TABLE_OVERSCAN_ROWS);
    expect(win.topSpacerHeightPx).toBe(
      win.startIndex * LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX,
    );
    expect(win.bottomSpacerHeightPx).toBe(
      (500 - win.endIndex) * LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX,
    );
  });
});

describe("LogsTable virtualization and memoized rows (#11751)", () => {
  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("renders all rows gracefully in zero-height JSDOM environments", () => {
    const logs: Array<Log> = makeLogs(120);

    render(
      <LogsTable
        logs={logs}
        serviceMap={{}}
        isLoading={false}
        onRowClick={() => {}}
      />,
    );

    expect(screen.getByText("Log entry message #0")).toBeInTheDocument();
    expect(screen.getByText("Log entry message #119")).toBeInTheDocument();
    expect(
      screen.queryByTestId(LOGS_TABLE_TOP_SPACER_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(LOGS_TABLE_BOTTOM_SPACER_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("windows large log lists inside a measurable scroll container and updates slice on scroll", () => {
    const logs: Array<Log> = makeLogs(500);
    const originalClientHeight: PropertyDescriptor | undefined =
      Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");

    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get(this: HTMLElement): number {
        return this.getAttribute("data-testid") === "scroll-shell" ? 440 : 0;
      },
    });

    try {
      const { container } = render(
        <div
          data-testid="scroll-shell"
          style={{ overflowY: "auto", height: "440px" }}
        >
          <LogsTable
            logs={logs}
            serviceMap={{}}
            isLoading={false}
            onRowClick={() => {}}
            selectedLogId="log-490"
            renderExpandedContent={(log: Log) => {
              return (
                <div data-testid="expanded-detail">{log.body?.toString()}</div>
              );
            }}
          />
        </div>,
      );

      // Top of list: row 0 is rendered, far-away non-selected row 250 is NOT in DOM.
      expect(screen.getByText("Log entry message #0")).toBeInTheDocument();
      expect(screen.queryByText("Log entry message #250")).toBeNull();
      expect(
        screen.getByTestId(LOGS_TABLE_BOTTOM_SPACER_TEST_ID),
      ).toBeInTheDocument();

      // Pinned selected row (#490) stays mounted with its expanded panel even when off-screen.
      expect(screen.getByTestId("expanded-detail")).toHaveTextContent(
        "Log entry message #490",
      );

      // Scroll down to row 250.
      const shell: HTMLElement = container.querySelector(
        '[data-testid="scroll-shell"]',
      ) as HTMLElement;
      shell.scrollTop = 250 * LOGS_TABLE_ESTIMATED_ROW_HEIGHT_PX;

      act(() => {
        fireEvent.scroll(shell);
      });

      expect(screen.getByText("Log entry message #250")).toBeInTheDocument();
      expect(screen.queryByText("Log entry message #0")).toBeNull();
      expect(
        screen.getByTestId(LOGS_TABLE_TOP_SPACER_TEST_ID),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId(LOGS_TABLE_BOTTOM_SPACER_TEST_ID),
      ).toBeInTheDocument();
    } finally {
      if (originalClientHeight) {
        Object.defineProperty(
          HTMLElement.prototype,
          "clientHeight",
          originalClientHeight,
        );
      } else {
        delete (HTMLElement.prototype as unknown as Record<string, unknown>)[
          "clientHeight"
        ];
      }
    }
  });

  test("LogsTableRow is wrapped in React.memo and skips re-rendering unchanged rows on live-tail updates", () => {
    expect((LogsTableRow as unknown as { $$typeof?: symbol }).$$typeof).toBe(
      Symbol.for("react.memo"),
    );

    const initialLogs: Array<Log> = makeLogs(3);
    const serviceMap: Record<string, never> = {};
    const bodyAccessCounts: Record<string, number> = {
      "log-0": 0,
      "log-1": 0,
      "log-2": 0,
    };

    for (const log of initialLogs) {
      const id: string = (log as unknown as { id: string }).id;
      const originalBody: string = log.body as string;
      Object.defineProperty(log, "body", {
        configurable: true,
        get(): string {
          bodyAccessCounts[id] = (bodyAccessCounts[id] || 0) + 1;
          return originalBody;
        },
      });
    }

    const view: ReturnType<typeof render> = render(
      <LogsTable
        logs={initialLogs}
        serviceMap={serviceMap}
        isLoading={false}
        onRowClick={() => {}}
        selectedColumns={["time", "message"]}
      />,
    );

    const initialLog0Reads: number = bodyAccessCounts["log-0"]!;
    const initialLog1Reads: number = bodyAccessCounts["log-1"]!;

    /*
     * Simulate a live-tail refresh prepending a brand-new log while existing Log instances stay unchanged,
     * even with a fresh inline onRowClick and fresh selectedColumns array literal!
     */
    const freshLog: Log = makeLogs(1)[0]!;
    (freshLog as unknown as { id: string }).id = "log-new";
    freshLog.body = "Newest live-tail entry";

    view.rerender(
      <LogsTable
        logs={[freshLog, ...initialLogs]}
        serviceMap={serviceMap}
        isLoading={false}
        onRowClick={() => {}}
        selectedColumns={["time", "message"]}
      />,
    );

    expect(screen.getByText("Newest live-tail entry")).toBeInTheDocument();
    // Unchanged rows did not re-render.
    expect(bodyAccessCounts["log-0"]).toBe(initialLog0Reads);
    expect(bodyAccessCounts["log-1"]).toBe(initialLog1Reads);
  });
});
