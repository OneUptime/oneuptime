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
import { Green } from "../../../../Types/BrandColors";
import IconProp from "../../../../Types/Icon/IconProp";
import { FeedItemProps } from "../../../../UI/Components/Feed/FeedItem";
import useFeedItems, {
  FeedPage,
  UseFeedItemsResult,
} from "../../../../UI/Components/Feed/useFeedItems";

/*
 * #12431: A LIVE FEED ASKS WHETHER IT CHANGED BEFORE IT READS ITSELF AGAIN.
 *
 * An open incident's, alert's or episode's feed looked for news every 20
 * seconds by reading its whole window again - every row, with its markdown
 * - when nothing had happened. Given a change marker (getFeedChangeMarker:
 * the feed's row count and its newest row), a live poll asks the marker,
 * and reads the window only when the marker is new. The first poll of a
 * feed reads the window once more, so that what is on show is known to hold
 * every change up to the marker kept.
 */

interface Row {
  id: string;
  text: string;
}

const POLL_IN_MS: number = 20000;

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

// What the server holds: a test adds a row, and the marker moves with it.
let serverRows: Array<Row> = [];
let windowReads: number = 0;
let markerAsks: number = 0;
let failNextMarker: boolean = false;
let failNextWindowRead: boolean = false;
// A window read, or a marker, held until the test lets it answer.
let heldWindowRead: { release: () => void } | null = null;
let holdNextWindowRead: boolean = false;
let heldMarker: { release: () => void } | null = null;
let holdNextMarker: boolean = false;

const getItems: (limit: number) => Promise<FeedPage<Row>> = async (
  limit: number,
): Promise<FeedPage<Row>> => {
  windowReads += 1;

  if (holdNextWindowRead) {
    holdNextWindowRead = false;
    await new Promise<void>((resolve: () => void) => {
      heldWindowRead = { release: resolve };
    });
  }

  if (failNextWindowRead) {
    failNextWindowRead = false;
    throw new Error("The server could not be reached");
  }

  return {
    data: serverRows.slice(0, limit),
    count: serverRows.length,
  };
};

const getChangeMarker: () => Promise<string> = async (): Promise<string> => {
  markerAsks += 1;
  // What the server holds when asked, not when the answer arrives.
  const marker: string = `${serverRows.length}|${serverRows[0]?.id || ""}`;

  if (holdNextMarker) {
    holdNextMarker = false;
    await new Promise<void>((resolve: () => void) => {
      heldMarker = { release: resolve };
    });
  }

  if (failNextMarker) {
    failNextMarker = false;
    throw new Error("The server could not be reached");
  }

  return marker;
};

let latest: UseFeedItemsResult | null = null;

interface HarnessProps {
  resourceKey?: string | undefined;
  viewKey?: string | undefined;
  isLive?: boolean | undefined;
  showModal?: boolean | undefined;
  hasMarker?: boolean | undefined;
}

function Harness(props: HarnessProps): ReactElement {
  const feed: UseFeedItemsResult = useFeedItems<Row>({
    resourceKey: props.resourceKey || "incident-1",
    viewKey: props.viewKey,
    isLive: props.isLive !== false,
    pollIntervalInMs: POLL_IN_MS,
    getItems: getItems,
    ...(props.hasMarker === false ? {} : { getChangeMarker: getChangeMarker }),
    mapItems: mapRows,
  });

  latest = feed;

  return (
    <div>
      <ul>
        {feed.feedItems.map((item: FeedItemProps) => {
          return <li key={item.key}>{item.textInMarkdown}</li>;
        })}
      </ul>
      {props.showModal && (
        <div role="dialog" aria-modal="true">
          Composer open
        </div>
      )}
    </div>
  );
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
  });
  await settle();
}

async function renderFeed(props: HarnessProps = {}): Promise<RenderResult> {
  const view: RenderResult = render(<Harness {...props} />);
  await settle();
  return view;
}

function addRow(row: Row): void {
  serverRows = [row, ...serverRows];
}

beforeEach(() => {
  jest.useFakeTimers();
  setDocumentVisibility("visible");
  serverRows = [{ id: "1", text: "Incident created" }];
  windowReads = 0;
  markerAsks = 0;
  failNextMarker = false;
  failNextWindowRead = false;
  heldWindowRead = null;
  holdNextWindowRead = false;
  heldMarker = null;
  holdNextMarker = false;
  latest = null;
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
  setDocumentVisibility("visible");
});

describe("a live feed with a change marker", () => {
  test("idle: after the first poll ties the marker to what is on show, each poll asks the marker alone", async () => {
    await renderFeed();

    expect(windowReads).toBe(1);
    expect(markerAsks).toBe(0);

    // The first poll: the marker, then the window once more.
    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(1);
    expect(windowReads).toBe(2);

    // Nothing happened: a minute of polls reads no window.
    await advance(POLL_IN_MS);
    await advance(POLL_IN_MS);
    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(4);
    expect(windowReads).toBe(2);
    expect(screen.getByText("Incident created")).toBeInTheDocument();
  });

  test("a new row moves the marker: the next poll reads the window, once, and the row shows", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);
    expect(windowReads).toBe(2);

    addRow({ id: "2", text: "Note added" });
    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(2);
    expect(windowReads).toBe(3);
    expect(screen.getByText("Note added")).toBeInTheDocument();

    // Read once: the polls after ask the marker alone again.
    await advance(POLL_IN_MS);
    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(4);
    expect(windowReads).toBe(3);
  });

  test("a row taken away moves the count, so the window is read again", async () => {
    serverRows = [
      { id: "2", text: "Call summary" },
      { id: "1", text: "Incident created" },
    ];
    await renderFeed();
    await advance(POLL_IN_MS);
    expect(screen.getByText("Call summary")).toBeInTheDocument();

    serverRows = [{ id: "1", text: "Incident created" }];
    await advance(POLL_IN_MS);

    expect(windowReads).toBe(3);
    expect(screen.queryByText("Call summary")).not.toBeInTheDocument();
  });

  test("a marker that cannot be read keeps the feed on show, reads nothing, and is asked again at the next poll", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);

    addRow({ id: "2", text: "Note added" });
    failNextMarker = true;
    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(2);
    expect(windowReads).toBe(2);
    expect(latest!.error).toBeUndefined();
    expect(screen.getByText("Incident created")).toBeInTheDocument();

    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(3);
    expect(windowReads).toBe(3);
    expect(screen.getByText("Note added")).toBeInTheDocument();
  });

  test("a window read that fails after a new marker keeps the feed on show and is made again at the next poll", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);

    addRow({ id: "2", text: "Note added" });
    failNextWindowRead = true;
    await advance(POLL_IN_MS);

    expect(windowReads).toBe(3);
    expect(latest!.error).toBeUndefined();
    expect(screen.queryByText("Note added")).not.toBeInTheDocument();

    // The marker was not kept: the same marker reads the window again.
    await advance(POLL_IN_MS);

    expect(windowReads).toBe(4);
    expect(screen.getByText("Note added")).toBeInTheDocument();
  });

  test("hidden, it asks nothing; shown again, it asks the marker at once and reads the window only if it moved", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(1);

    setDocumentVisibility("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await advance(POLL_IN_MS * 5);

    expect(markerAsks).toBe(1);
    expect(windowReads).toBe(2);

    setDocumentVisibility("visible");
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await settle();

    expect(markerAsks).toBe(2);
    expect(windowReads).toBe(2);

    // Hidden again, while a row is added: shown, it reads the window.
    setDocumentVisibility("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    addRow({ id: "2", text: "Note added" });
    setDocumentVisibility("visible");
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await settle();

    expect(markerAsks).toBe(3);
    expect(windowReads).toBe(3);
    expect(screen.getByText("Note added")).toBeInTheDocument();
  });

  test("an open dialog holds the poll: nothing is asked", async () => {
    const view: RenderResult = await renderFeed();
    await advance(POLL_IN_MS);

    view.rerender(<Harness showModal={true} />);
    await advance(POLL_IN_MS * 3);

    expect(markerAsks).toBe(1);
    expect(windowReads).toBe(2);
  });

  test("another view of the feed is read again at its first poll, though its marker reads the same", async () => {
    const view: RenderResult = await renderFeed({ viewKey: "desc|" });
    await advance(POLL_IN_MS);
    expect(windowReads).toBe(2);

    // The reader picks another view: read at once, as before.
    view.rerender(<Harness viewKey="asc|" />);
    await settle();
    expect(windowReads).toBe(3);

    // Its first poll ties the marker to it.
    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(2);
    expect(windowReads).toBe(4);

    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(3);
    expect(windowReads).toBe(4);
  });

  test("the reader's Refresh keeps the marker: an unchanged marker after it reads nothing more", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);
    expect(windowReads).toBe(2);

    await act(async () => {
      await latest!.refresh();
    });
    expect(windowReads).toBe(3);

    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(2);
    expect(windowReads).toBe(3);
  });

  test("no poll starts while the reader's own read is out", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);
    expect(windowReads).toBe(2);

    holdNextWindowRead = true;
    act(() => {
      latest!.loadMore();
    });
    await settle();
    expect(windowReads).toBe(3);

    await advance(POLL_IN_MS * 2);

    expect(markerAsks).toBe(1);
    expect(windowReads).toBe(3);

    await act(async () => {
      heldWindowRead!.release();
    });
    await settle();
    expect(latest!.isLoadingMore).toBe(false);
  });

  test("a poll whose marker comes back new while the reader's own read is out leaves that read be, and reads at the next poll", async () => {
    await renderFeed();
    await advance(POLL_IN_MS);
    expect(windowReads).toBe(2);

    // The poll's marker is out when the reader presses More.
    addRow({ id: "2", text: "Note added" });
    holdNextMarker = true;
    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(2);
    expect(heldMarker).not.toBeNull();

    holdNextWindowRead = true;
    act(() => {
      latest!.loadMore();
    });
    await settle();
    expect(windowReads).toBe(3);

    // The marker is new, and the reader's read is out: no read of its own.
    await act(async () => {
      heldMarker!.release();
    });
    await settle();
    expect(windowReads).toBe(3);

    await act(async () => {
      heldWindowRead!.release();
    });
    await settle();
    expect(screen.getByText("Note added")).toBeInTheDocument();
    expect(latest!.isLoadingMore).toBe(false);

    // The marker kept is still the one from before the row: read once more.
    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(3);
    expect(windowReads).toBe(4);

    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(4);
    expect(windowReads).toBe(4);
  });

  test("a feed that is not live asks nothing, and one that stops being live or goes away asks nothing more", async () => {
    const view: RenderResult = await renderFeed({ isLive: false });
    await advance(POLL_IN_MS * 3);

    expect(markerAsks).toBe(0);
    expect(windowReads).toBe(1);

    view.rerender(<Harness />);
    await advance(POLL_IN_MS);
    expect(markerAsks).toBe(1);

    view.rerender(<Harness isLive={false} />);
    await advance(POLL_IN_MS * 3);
    expect(markerAsks).toBe(1);

    view.rerender(<Harness />);
    view.unmount();
    await advance(POLL_IN_MS * 3);
    expect(markerAsks).toBe(1);
  });

  test("without a marker, every poll reads the window, as before", async () => {
    await renderFeed({ hasMarker: false });

    await advance(POLL_IN_MS);
    await advance(POLL_IN_MS);
    await advance(POLL_IN_MS);

    expect(markerAsks).toBe(0);
    expect(windowReads).toBe(4);
  });
});
