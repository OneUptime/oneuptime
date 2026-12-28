import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import TelemetryViewer from "../../../../UI/Components/TelemetryViewer/TelemetryViewer";
import TimeRange from "../../../../Types/Time/TimeRange";

interface Item {
  id: string;
  label: string;
}

afterEach(() => {
  cleanup();
});

function renderViewer(options: {
  items: Array<Item>;
  isLoading?: boolean | undefined;
  error?: string | undefined;
  listHeader?: React.ReactNode;
}): void {
  render(
    <TelemetryViewer<Item>
      items={options.items}
      isLoading={Boolean(options.isLoading)}
      error={options.error}
      listHeader={options.listHeader}
      renderRow={(item: Item): ReactElement => {
        return <div data-testid={`row-${item.id}`}>{item.label}</div>;
      }}
      getRowKey={(item: Item): string => {
        return item.id;
      }}
      searchValue=""
      onSearchChange={jest.fn()}
      onSearchSubmit={jest.fn()}
      timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
      onTimeRangeChange={jest.fn()}
      page={1}
      pageSize={50}
      totalCount={options.items.length}
      onPageChange={jest.fn()}
      onPageSizeChange={jest.fn()}
    />,
  );
}

describe("TelemetryViewer listHeader", () => {
  test("renders listHeader directly above the rows when items exist", () => {
    renderViewer({
      items: [{ id: "1", label: "GET /checkout" }],
      listHeader: <div data-testid="custom-list-header">Column Header</div>,
    });

    const header: HTMLElement = screen.getByTestId("custom-list-header");
    const row: HTMLElement = screen.getByTestId("row-1");

    expect(header).toBeInTheDocument();
    expect(
      header.compareDocumentPosition(row) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("keeps listHeader mounted while reloading over existing rows so sorting causes no layout jump", () => {
    renderViewer({
      items: [{ id: "1", label: "GET /checkout" }],
      isLoading: true,
      listHeader: <div data-testid="custom-list-header">Column Header</div>,
    });

    expect(screen.getByTestId("custom-list-header")).toBeInTheDocument();
  });

  test("hides listHeader when the list is empty or errored", () => {
    renderViewer({
      items: [],
      listHeader: <div data-testid="custom-list-header">Column Header</div>,
    });
    expect(screen.queryByTestId("custom-list-header")).not.toBeInTheDocument();

    cleanup();

    renderViewer({
      items: [{ id: "1", label: "GET /checkout" }],
      error: "Query failed",
      listHeader: <div data-testid="custom-list-header">Column Header</div>,
    });
    expect(screen.queryByTestId("custom-list-header")).not.toBeInTheDocument();
  });
});
