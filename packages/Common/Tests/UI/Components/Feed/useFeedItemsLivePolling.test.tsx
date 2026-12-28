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
  render,
  RenderResult,
  screen,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import { Green } from "../../../../Types/BrandColors";
import IconProp from "../../../../Types/Icon/IconProp";
import FeedCard from "../../../../UI/Components/Feed/FeedCard";
import { FeedItemProps } from "../../../../UI/Components/Feed/FeedItem";
import { DEFAULT_FEED_OPTIONS } from "../../../../UI/Components/Feed/FeedOptions";
import useFeedItems, {
  FeedPage,
  UseFeedItemsResult,
} from "../../../../UI/Components/Feed/useFeedItems";

interface Row {
  id: string;
  text: string;
}

const mapRows: (rows: Array<Row>) => Array<FeedItemProps> = (
  rows: Array<Row>,
): Array<FeedItemProps> => {
  return rows.map((row: Row): FeedItemProps => {
    return {
      key: row.id,
      textInMarkdown: row.text,
      itemDateTime: new Date("2026-01-01T00:00:00.000Z"),
      color: Green,
      icon: IconProp.Check,
    };
  });
};

function setDocumentVisibility(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    value: state,
  });
}

describe("useFeedItems visibility-aware live polling (#11992)", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    setDocumentVisibility("visible");
  });

  afterEach(() => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    setDocumentVisibility("visible");
  });

  test("polls silently while visible, pauses when hidden, resumes on visibilitychange, skips while modal is open, and cleans up on unmount", async () => {
    let callCount: number = 0;
    const getItems: MockFunction = getJestMockFunction();
    getItems.mockImplementation(async (): Promise<FeedPage<Row>> => {
      callCount += 1;
      return {
        data: [
          { id: "1", text: "Initial event" },
          ...(callCount >= 2 ? [{ id: "2", text: "New live entry" }] : []),
        ],
        count: callCount >= 2 ? 2 : 1,
      };
    });

    let latest: UseFeedItemsResult | null = null;
    const loadingHistory: Array<boolean> = [];

    const Harness: React.FunctionComponent<{
      isLive: boolean;
      showModal?: boolean;
    }> = (props: { isLive: boolean; showModal?: boolean }): ReactElement => {
      const feed: UseFeedItemsResult = useFeedItems<Row>({
        resourceKey: "incident-1",
        isLive: props.isLive,
        pollIntervalInMs: 20000,
        getItems: getItems as unknown as (
          limit: number,
        ) => Promise<FeedPage<Row>>,
        mapItems: mapRows,
      });

      latest = feed;
      loadingHistory.push(feed.isLoading);

      return (
        <div>
          <span data-testid="item-count">{feed.feedItems.length}</span>
          {props.showModal && (
            <div role="dialog" aria-modal="true">
              Composer open
            </div>
          )}
        </div>
      );
    };

    const view: RenderResult = render(<Harness isLive={true} />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("item-count")).toHaveTextContent("1");
    loadingHistory.length = 0;

    // 1. Poll fires at 20s while visible and merges silently without flashing isLoading.
    await act(async () => {
      jest.advanceTimersByTime(20000);
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("item-count")).toHaveTextContent("2");
    expect(
      loadingHistory.every((loading: boolean) => {
        return !loading;
      }),
    ).toBe(true);

    // 2. Hidden tab pauses polling completely.
    setDocumentVisibility("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });

    await act(async () => {
      jest.advanceTimersByTime(60000);
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(2);

    // 3. Returning to visible immediately refreshes silently.
    setDocumentVisibility("visible");
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(3);

    // 4. Open modal dialog pauses background polls so open composers aren't disturbed.
    view.rerender(<Harness isLive={true} showModal={true} />);
    await act(async () => {
      jest.advanceTimersByTime(20000);
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(3);

    // 5. Transient background poll failure keeps existing items & no error banner.
    view.rerender(<Harness isLive={true} showModal={false} />);
    getItems.mockRejectedValueOnce(
      new Error("Transient network blip") as never,
    );

    await act(async () => {
      jest.advanceTimersByTime(20000);
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(4);
    expect(latest!.error).toBeUndefined();
    expect(screen.getByTestId("item-count")).toHaveTextContent("2");

    // 6. Disabling isLive (e.g. incident resolved) stops polling cleanly.
    view.rerender(<Harness isLive={false} />);
    await act(async () => {
      jest.advanceTimersByTime(60000);
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(4);

    // Re-enable and unmount: cleans up timers cleanly.
    view.rerender(<Harness isLive={true} />);
    view.unmount();
    await act(async () => {
      jest.advanceTimersByTime(60000);
      await Promise.resolve();
    });

    expect(getItems).toHaveBeenCalledTimes(4);
  });
});

describe("FeedCard pulsing Live status pill (#11992)", () => {
  afterEach(() => {
    cleanup();
  });

  test("renders pulsing Live Pill only when isLive is true", () => {
    const view: RenderResult = render(
      <FeedCard
        title="Incident Feed"
        isLive={true}
        feedOptions={{
          options: DEFAULT_FEED_OPTIONS,
          optionsKey: "desc|",
          isFiltered: false,
          eventTypeOptions: [],
          setOptions: () => {},
        }}
        onRefresh={() => {}}
      >
        <div>Body</div>
      </FeedCard>,
    );

    const livePill: HTMLElement = screen.getByTestId("feed-live-pill");
    expect(livePill).toHaveTextContent("Live");
    expect(livePill).toHaveAttribute("data-tone", "success");

    view.rerender(
      <FeedCard
        title="Incident Feed"
        isLive={false}
        feedOptions={{
          options: DEFAULT_FEED_OPTIONS,
          optionsKey: "desc|",
          isFiltered: false,
          eventTypeOptions: [],
          setOptions: () => {},
        }}
        onRefresh={() => {}}
      >
        <div>Body</div>
      </FeedCard>,
    );

    expect(screen.queryByTestId("feed-live-pill")).toBeNull();
  });
});
