import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS,
  LIVE_UPDATES_CHECK_HOLD_MS,
  LiveUpdatesCheckOutcome,
  LiveUpdatesCheckResult,
} from "../../../Types/InstallationHealth/LiveUpdatesCheck";
import {
  LiveUpdatesCheck,
  LiveUpdatesCheckSocket,
  LiveUpdatesCheckSocketOptions,
  runLiveUpdatesCheck,
} from "../../../UI/Utils/LiveUpdatesCheck";

/*
 * A LIVE UPDATES CONNECTION OF ITS OWN, FROM THE ADMIN'S BROWSER (#12776).
 *
 * The test opens a WebSocket where every page opens its live updates, and
 * holds it open past 60 seconds. When the WebSocket does not open, it tries
 * long-polling. It never reconnects, never emits anything - so it joins no
 * room and starts no session - and closes what it opened.
 */

// A Socket.IO client socket, driven by the test.
class FakeSocket implements LiveUpdatesCheckSocket {
  public listeners: Map<string, Array<(...args: Array<unknown>) => void>> =
    new Map();
  public disconnects: number = 0;
  public emitted: Array<string> = [];

  public constructor(
    public readonly url: string,
    public readonly options: LiveUpdatesCheckSocketOptions,
  ) {}

  public on(event: string, listener: (...args: Array<unknown>) => void): this {
    this.listeners.set(event, [...(this.listeners.get(event) || []), listener]);
    return this;
  }

  public emit(event: string): void {
    this.emitted.push(event);
  }

  public fire(event: string, ...args: Array<unknown>): void {
    for (const listener of this.listeners.get(event) || []) {
      listener(...args);
    }
  }

  public disconnect(): this {
    this.disconnects++;
    return this;
  }
}

let sockets: Array<FakeSocket> = [];
let clock: number = 0;

const start: () => LiveUpdatesCheck = (): LiveUpdatesCheck => {
  return runLiveUpdatesCheck({
    url: "https://oneuptime.example.com",
    path: "/realtime/socket",
    open: (
      url: string,
      options: LiveUpdatesCheckSocketOptions,
    ): LiveUpdatesCheckSocket => {
      const socket: FakeSocket = new FakeSocket(url, options);
      sockets.push(socket);
      return socket;
    },
    now: (): number => {
      return clock;
    },
  });
};

const later: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  clock += ms;
  jest.advanceTimersByTime(ms);

  for (let i: number = 0; i < 5; i++) {
    await Promise.resolve();
  }
};

beforeEach(() => {
  jest.useFakeTimers();
  sockets = [];
  clock = 1_000_000;
});

afterEach(() => {
  jest.useRealTimers();
});

describe("the live updates test", () => {
  test("opens a WebSocket of its own to where pages open live updates, that never reconnects", async () => {
    start();
    await later(0);

    expect(sockets).toHaveLength(1);
    expect(sockets[0]!.url).toBe("https://oneuptime.example.com");
    expect(sockets[0]!.options).toEqual(
      expect.objectContaining({
        path: "/realtime/socket",
        transports: ["websocket"],
        tryAllTransports: false,
        reconnection: false,
        forceNew: true,
        multiplex: false,
        timeout: LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS,
      }),
    );
  });

  test("a WebSocket that opens and stays open past 60 seconds: working, with how long the first message took, and closed after", async () => {
    const check: LiveUpdatesCheck = start();

    await later(120);
    sockets[0]!.fire("connect");
    await later(LIVE_UPDATES_CHECK_HOLD_MS);

    const result: LiveUpdatesCheckResult | null = await check.result;

    expect(LIVE_UPDATES_CHECK_HOLD_MS).toBeGreaterThan(60 * 1000);
    expect(result).toEqual({
      outcome: LiveUpdatesCheckOutcome.Working,
      address: "https://oneuptime.example.com/realtime/socket",
      firstMessageInMs: 120,
      closedAfterMs: null,
      reason: null,
    });
    expect(sockets[0]!.disconnects).toBeGreaterThan(0);
    // Asked for nothing: no room, no session.
    expect(sockets[0]!.emitted).toEqual([]);
    expect(sockets).toHaveLength(1);
  });

  test("a WebSocket a proxy closes after 60 seconds: cut off, with when", async () => {
    const check: LiveUpdatesCheck = start();

    await later(50);
    sockets[0]!.fire("connect");
    await later(60 * 1000);
    sockets[0]!.fire("disconnect", "transport close");

    expect(await check.result).toEqual({
      outcome: LiveUpdatesCheckOutcome.CutOff,
      address: "https://oneuptime.example.com/realtime/socket",
      firstMessageInMs: 50,
      closedAfterMs: 60 * 1000,
      reason: "transport close",
    });
  });

  test("closed only once the hold was over - its timer late, in a tab in the background - is a connection that stayed open", async () => {
    const check: LiveUpdatesCheck = start();

    await later(40);
    sockets[0]!.fire("connect");
    // The computer slept: the clock moved on, the hold's timer did not fire.
    clock += LIVE_UPDATES_CHECK_HOLD_MS + 5 * 60 * 1000;
    sockets[0]!.fire("disconnect", "ping timeout");

    expect(await check.result).toEqual({
      outcome: LiveUpdatesCheckOutcome.Working,
      address: "https://oneuptime.example.com/realtime/socket",
      firstMessageInMs: 40,
      closedAfterMs: null,
      reason: null,
    });
  });

  test("a WebSocket that does not open while long-polling does: WebSocket blocked, and the polling connection is closed at once", async () => {
    const check: LiveUpdatesCheck = start();

    await later(30);
    sockets[0]!.fire("connect_error", new Error("websocket error"));
    await later(0);

    expect(sockets).toHaveLength(2);
    expect(sockets[1]!.options.transports).toEqual(["polling"]);
    expect(sockets[1]!.options.reconnection).toBe(false);

    sockets[1]!.fire("connect");

    expect(await check.result).toEqual({
      outcome: LiveUpdatesCheckOutcome.WebSocketBlocked,
      address: "https://oneuptime.example.com/realtime/socket",
      firstMessageInMs: null,
      closedAfterMs: null,
      reason: "websocket error",
    });
    expect(sockets[0]!.disconnects).toBeGreaterThan(0);
    expect(sockets[1]!.disconnects).toBeGreaterThan(0);
    expect(sockets[1]!.emitted).toEqual([]);
  });

  test("neither opens: unreachable", async () => {
    const check: LiveUpdatesCheck = start();

    await later(10);
    sockets[0]!.fire("connect_error", new Error("websocket error"));
    await later(0);
    sockets[1]!.fire("connect_error", new Error("xhr poll error"));

    expect((await check.result)?.outcome).toBe(
      LiveUpdatesCheckOutcome.Unreachable,
    );
  });

  test("a socket that says nothing at all gives up after its timeout, and tries long-polling", async () => {
    const check: LiveUpdatesCheck = start();

    await later(LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS + 2000);

    expect(sockets).toHaveLength(2);

    await later(LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS + 2000);

    expect(await check.result).toEqual(
      expect.objectContaining({
        outcome: LiveUpdatesCheckOutcome.Unreachable,
        reason: "timeout",
      }),
    );
  });

  test("a socket that cannot even be made: tried over long-polling, then unreachable", async () => {
    const check: LiveUpdatesCheck = runLiveUpdatesCheck({
      url: "https://oneuptime.example.com",
      path: "/realtime/socket",
      open: (): LiveUpdatesCheckSocket => {
        throw new Error("WebSocket is not available");
      },
    });

    expect(await check.result).toEqual(
      expect.objectContaining({
        outcome: LiveUpdatesCheckOutcome.Unreachable,
        reason: "WebSocket is not available",
      }),
    );
  });

  test("cancelled - the page closed, or Re-check: nothing found, and the socket closed", async () => {
    const check: LiveUpdatesCheck = start();

    await later(10);
    sockets[0]!.fire("connect");
    await later(1000);

    check.cancel();

    expect(await check.result).toBeNull();
    expect(sockets[0]!.disconnects).toBeGreaterThan(0);
    expect(sockets).toHaveLength(1);
  });
});
