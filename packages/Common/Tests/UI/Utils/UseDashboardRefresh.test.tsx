import CoreAPI, { APIFetchOptions } from "../../../Utils/API";
import BaseAPI from "../../../UI/Utils/API/API";
import RequestsInFlight from "../../../UI/Utils/API/RequestsInFlight";
import useVisibilityAwareInterval from "../../../UI/Hooks/useVisibilityAwareInterval";
import useDashboardRefresh, {
  DASHBOARD_REFRESH_MAX_WAIT_IN_MS,
  DASHBOARD_REFRESH_QUIET_PERIOD_IN_MS,
  DashboardRefresh,
} from "../../../UI/Utils/UseDashboardRefresh";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import { act, cleanup, render } from "@testing-library/react";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A DASHBOARD'S AUTO-REFRESH WAITS FOR ITS LAST REFRESH'S READS (#12438).
 *
 * A board as both dashboard shells build it: useDashboardRefresh's count
 * handed to every widget, and its autoRefresh handed to
 * useVisibilityAwareInterval. Each widget sends a read through the
 * browser's API client whenever its count changes, as the dashboard's
 * widgets do; the server is a stand-in whose answers take as long as the
 * test says. Before, the shells' refresh returned nothing, so the
 * interval's "skip a tick while the last one is pending" never engaged:
 * with reads slower than the interval, each tick sent the whole board's
 * reads again on top of the ones still in flight.
 */

const READ_URL: URL = URL.fromString("https://oneuptime.test/api/widget-read");
const INTERVAL_MS: number = 10000;

interface SentRead {
  widget: string;
  // From the start of the test.
  sentAtMs: number;
  answeredAtMs: number | null;
}

// The server: each read answers after readTimeMs, or never.
const server: {
  startedAtMs: number;
  readTimeMs: number;
  answersReads: boolean;
  reads: Array<SentRead>;
  inFlight: number;
  mostInFlight: number;
} = {
  startedAtMs: 0,
  readTimeMs: 1000,
  answersReads: true,
  reads: [],
  inFlight: 0,
  mostInFlight: 0,
};

function now(): number {
  return Date.now() - server.startedAtMs;
}

// When each read was sent, one entry for each moment some were.
function sendTimesInSeconds(): Array<number> {
  const times: Array<number> = [];

  for (const read of server.reads) {
    const seconds: number = Math.round(read.sentAtMs / 100) / 10;

    if (times[times.length - 1] !== seconds) {
      times.push(seconds);
    }
  }

  return times;
}

function readsSentAt(seconds: number): Array<string> {
  return server.reads
    .filter((read: SentRead) => {
      return Math.round(read.sentAtMs / 100) / 10 === seconds;
    })
    .map((read: SentRead) => {
      return read.widget;
    });
}

async function flushPromises(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await Promise.resolve();
  }
}

// Fake time on in steps, with what each step settles drawn before the next.
async function advance(ms: number, stepMs: number = 100): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    await act(async () => {
      jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
      await flushPromises();
    });
  }
}

interface ProbeWidgetProps {
  name: string;
  refreshTick: number;
  // Reads again once its first answer is back: a chart's fallback query.
  readsTwice: boolean;
}

// A widget: one read each time its count changes, in an effect.
const ProbeWidget: FunctionComponent<ProbeWidgetProps> = (
  props: ProbeWidgetProps,
): ReactElement => {
  useEffect(() => {
    const read: () => Promise<void> = async (): Promise<void> => {
      await BaseAPI.post<JSONObject>({
        url: READ_URL,
        data: { widget: props.name },
      });

      if (props.readsTwice) {
        await BaseAPI.post<JSONObject>({
          url: READ_URL,
          data: { widget: `${props.name} again` },
        });
      }
    };

    read().catch(() => {
      // A widget draws its own error; the test reads what was sent.
    });
  }, [props.refreshTick]);

  return <div data-testid={`widget-${props.name}`} />;
};

let board: DashboardRefresh | null = null;

interface BoardBeforeProps {
  widgets: Array<string>;
  intervalMs: number | null;
}

interface BoardProps extends BoardBeforeProps {
  readsTwice?: boolean | undefined;
  onRefresh?: (() => void) | undefined;
}

const Board: FunctionComponent<BoardProps> = (
  props: BoardProps,
): ReactElement => {
  const dashboardRefresh: DashboardRefresh = useDashboardRefresh({
    onRefresh: props.onRefresh,
  });

  useVisibilityAwareInterval(dashboardRefresh.autoRefresh, props.intervalMs, {
    jitterRatio: 0,
  });

  board = dashboardRefresh;

  return (
    <div>
      {props.widgets.map((name: string) => {
        return (
          <ProbeWidget
            key={name}
            name={name}
            refreshTick={dashboardRefresh.refreshTick}
            readsTwice={Boolean(props.readsTwice)}
          />
        );
      })}
    </div>
  );
};

/*
 * The board as it was before #12438: a refresh that returns nothing, so the
 * interval never knows a round is still in flight.
 */
const BoardBefore: FunctionComponent<BoardBeforeProps> = (
  props: BoardBeforeProps,
): ReactElement => {
  const [refreshTick, setRefreshTick] = useState<number>(0);

  useVisibilityAwareInterval(
    () => {
      setRefreshTick((previous: number) => {
        return previous + 1;
      });
    },
    props.intervalMs,
    { jitterRatio: 0 },
  );

  return (
    <div>
      {props.widgets.map((name: string) => {
        return (
          <ProbeWidget
            key={name}
            name={name}
            refreshTick={refreshTick}
            readsTwice={false}
          />
        );
      })}
    </div>
  );
};

const WIDGETS: Array<string> = ["latency", "errors", "throughput"];

let baselineWatcherCount: number = 0;

beforeEach(() => {
  jest.useFakeTimers();
  board = null;
  server.startedAtMs = Date.now();
  server.readTimeMs = 1000;
  server.answersReads = true;
  server.reads = [];
  server.inFlight = 0;
  server.mostInFlight = 0;
  baselineWatcherCount = RequestsInFlight.getWatcherCount();

  jest.spyOn(CoreAPI, "fetch").mockImplementation(((
    options: APIFetchOptions,
  ): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
    const read: SentRead = {
      widget: String((options.data as JSONObject)["widget"]),
      sentAtMs: now(),
      answeredAtMs: null,
    };

    server.reads.push(read);
    server.inFlight++;
    server.mostInFlight = Math.max(server.mostInFlight, server.inFlight);

    const answersRead: boolean = server.answersReads;

    return new Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>(
      (
        resolve: (value: HTTPResponse<JSONObject> | HTTPErrorResponse) => void,
      ) => {
        if (!answersRead) {
          return;
        }

        setTimeout(() => {
          server.inFlight--;
          read.answeredAtMs = now();
          resolve(new HTTPResponse<JSONObject>(200, {}, {}));
        }, server.readTimeMs);
      },
    );
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("reads slower than the interval", () => {
  test("no refresh is sent until every read of the last one has answered", async () => {
    server.readTimeMs = 25000;

    render(<Board widgets={WIDGETS} intervalMs={INTERVAL_MS} />);
    await advance(99000);

    /*
     * 0 s: the board's first reads. 10 s: the first refresh. 20 s and 30 s:
     * its reads are still in flight (they answer at 35 s), so nothing is
     * sent. 40 s: the next refresh, and so on.
     */
    expect(sendTimesInSeconds()).toStrictEqual([0, 10, 40, 70]);

    for (const seconds of [10, 40, 70]) {
      // Every widget reads, once, on each refresh.
      expect(readsSentAt(seconds).sort()).toStrictEqual([...WIDGETS].sort());
    }

    // A refresh's reads are sent only once the last refresh's have answered.
    const refreshes: Array<Array<SentRead>> = [10, 40, 70].map(
      (seconds: number) => {
        return server.reads.filter((read: SentRead) => {
          return Math.round(read.sentAtMs / 1000) === seconds;
        });
      },
    );

    for (let index: number = 1; index < refreshes.length; index++) {
      const lastAnsweredAtMs: number = Math.max(
        ...refreshes[index - 1]!.map((read: SentRead) => {
          return read.answeredAtMs as number;
        }),
      );
      const firstSentAtMs: number = Math.min(
        ...refreshes[index]!.map((read: SentRead) => {
          return read.sentAtMs;
        }),
      );

      expect(firstSentAtMs).toBeGreaterThan(lastAnsweredAtMs);
    }
  });

  test("before: every tick sent the whole board again on top of the reads still in flight", async () => {
    server.readTimeMs = 25000;

    render(<BoardBefore widgets={WIDGETS} intervalMs={INTERVAL_MS} />);
    await advance(99000);

    expect(sendTimesInSeconds()).toStrictEqual([
      0, 10, 20, 30, 40, 50, 60, 70, 80, 90,
    ]);
    // Three rounds of three widgets in flight at once.
    expect(server.mostInFlight).toBe(9);
  });

  test("the reads in flight at once: one refresh's, and the board's first", async () => {
    server.readTimeMs = 25000;

    render(<Board widgets={WIDGETS} intervalMs={INTERVAL_MS} />);
    await advance(99000);

    /*
     * The board's first reads are not a refresh: the first tick (10 s) goes
     * out while they are still in flight (until 25 s). From then on, never
     * more than one refresh's reads.
     */
    expect(server.mostInFlight).toBe(6);

    const inFlightAfterTheFirstReads: Array<number> = [];

    for (let ms: number = 26000; ms < 99000; ms += 500) {
      inFlightAfterTheFirstReads.push(
        server.reads.filter((read: SentRead) => {
          return (
            read.sentAtMs <= ms &&
            (read.answeredAtMs === null || read.answeredAtMs > ms)
          );
        }).length,
      );
    }

    expect(Math.max(...inFlightAfterTheFirstReads)).toBe(WIDGETS.length);
  });

  test("a widget that reads again once its first answer is back holds the next refresh until that answer too", async () => {
    // 6 s a read, two in a row: 12 s for each widget, longer than the interval.
    server.readTimeMs = 6000;

    render(<Board widgets={["chart"]} intervalMs={INTERVAL_MS} readsTwice />);
    await advance(59000);

    /*
     * 0 s and 6 s: the first draw. 10 s, then 16 s off the back of it: the
     * first refresh, done at 22 s. 20 s: nothing. 30 s: the next refresh.
     */
    expect(sendTimesInSeconds()).toStrictEqual([0, 6, 10, 16, 30, 36, 50, 56]);
    expect(readsSentAt(16)).toStrictEqual(["chart again"]);
  });

  test("a read that never answers holds the auto-refresh no longer than the longest wait", async () => {
    const intervalMs: number = 7000;
    render(<Board widgets={["stuck"]} intervalMs={intervalMs} />);

    // The first draw answers; from the first refresh on, nothing does.
    await advance(1000);
    server.answersReads = false;

    await advance(DASHBOARD_REFRESH_MAX_WAIT_IN_MS + 20000, 500);

    const refreshTimes: Array<number> = server.reads
      .map((read: SentRead) => {
        return read.sentAtMs;
      })
      .slice(1);

    // The first refresh at 7 s; nothing more until its longest wait is over.
    expect(refreshTimes[0]).toBe(intervalMs);
    expect(refreshTimes[1]).toBeGreaterThan(
      intervalMs + DASHBOARD_REFRESH_MAX_WAIT_IN_MS,
    );
    expect(refreshTimes[1]).toBeLessThanOrEqual(
      intervalMs + DASHBOARD_REFRESH_MAX_WAIT_IN_MS + intervalMs,
    );
  });
});

describe("reads quicker than the interval", () => {
  test("a refresh on every tick, as before", async () => {
    server.readTimeMs = 1000;

    render(<Board widgets={WIDGETS} intervalMs={INTERVAL_MS} />);
    await advance(59000);

    expect(sendTimesInSeconds()).toStrictEqual([0, 10, 20, 30, 40, 50]);
    expect(server.mostInFlight).toBe(WIDGETS.length);
  });

  test("a refresh is done once its last answer is back, and the quiet period after it", async () => {
    server.readTimeMs = 1000;
    const settledAt: Array<number> = [];

    render(<Board widgets={WIDGETS} intervalMs={null} />);
    await advance(2000);

    await act(async () => {
      board!.refresh().then(() => {
        settledAt.push(now());
      });
      await flushPromises();
    });

    const sentAtMs: number = now();
    await advance(3000, 50);

    expect(settledAt).toHaveLength(1);
    expect(settledAt[0]).toBeGreaterThanOrEqual(
      sentAtMs + 1000 + DASHBOARD_REFRESH_QUIET_PERIOD_IN_MS,
    );
    expect(settledAt[0]).toBeLessThanOrEqual(
      sentAtMs + 1000 + DASHBOARD_REFRESH_QUIET_PERIOD_IN_MS + 100,
    );
  });
});

describe("the Refresh button", () => {
  test("refreshes at once, whatever is in flight, and the auto-refresh then waits for it", async () => {
    server.readTimeMs = 25000;

    render(<Board widgets={["latency"]} intervalMs={INTERVAL_MS} />);
    await advance(5000);

    // Refresh at 5 s: its read answers at 30 s.
    await act(async () => {
      board!.refresh();
      await flushPromises();
    });

    await advance(40000);

    // Pressed again at 45 s, while the 40 s refresh is in flight: sent at once.
    await act(async () => {
      board!.refresh();
      await flushPromises();
    });

    /*
     * 0 s: the first draw. 5 s: the press. 10 s to 30 s: the auto-refresh
     * waits for it. 40 s: the auto-refresh. 45 s: the second press.
     */
    expect(sendTimesInSeconds()).toStrictEqual([0, 5, 40, 45]);
  });

  test("onRefresh is told of each refresh, and not of a tick that sent nothing", async () => {
    server.readTimeMs = 25000;
    let refreshes: number = 0;

    render(
      <Board
        widgets={["latency"]}
        intervalMs={INTERVAL_MS}
        onRefresh={() => {
          refreshes++;
        }}
      />,
    );
    await advance(45000);

    // The refreshes at 10 s and 40 s; not the ticks at 20 s and 30 s.
    expect(refreshes).toBe(2);
    expect(sendTimesInSeconds()).toStrictEqual([0, 10, 40]);
  });
});

describe("a board that leaves the page", () => {
  test("ends its refreshes: nothing is left watching the page's requests", async () => {
    server.readTimeMs = 25000;

    const { unmount } = render(
      <Board widgets={WIDGETS} intervalMs={INTERVAL_MS} />,
    );
    await advance(12000);

    // The refresh at 10 s is still in flight.
    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount + 1);

    unmount();

    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount);
  });

  test("refresh and autoRefresh keep their identity for the life of the board", async () => {
    render(<Board widgets={["latency"]} intervalMs={INTERVAL_MS} />);
    const first: DashboardRefresh = board!;

    await advance(21000);

    expect(board!.refreshTick).toBe(2);
    expect(board!.refresh).toBe(first.refresh);
    expect(board!.autoRefresh).toBe(first.autoRefresh);
  });
});
