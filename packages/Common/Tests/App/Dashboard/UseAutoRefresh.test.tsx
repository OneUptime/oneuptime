import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import type { Mock } from "jest-mock";
import * as React from "react";
import { AutoRefreshInterval } from "../../../Types/Dashboard/DashboardViewConfig";
import useAutoRefresh, {
  UseAutoRefreshResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/useAutoRefresh";
import {
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";
import { deferred, Deferred } from "./TimeRangeZoomPageHarness";

/*
 * useAutoRefresh: the auto-refresh every resource overview shares - the
 * Kubernetes cluster, a host and its process, service and unit pages, a
 * Docker or Podman host, a Proxmox cluster, a vCenter, an IoT fleet, and
 * the Services, Database, Ceph, RUM and other overviews before them.
 *
 * #12426: the infrastructure overviews ran a setInterval of their own,
 * which kept reading while the tab was hidden (people leave a cluster's
 * page open for days: some 17 reads a tick on Kubernetes, about 25,000 a
 * day from a forgotten tab), fired in step across tabs opened together,
 * and on Kubernetes and IoT started a round while the last one still ran.
 * The hook keeps the person's interval for the page under the page's own
 * name, and its timer stops while the tab is hidden, catches up once when
 * it is shown again, spreads each tick a little, and never starts a round
 * while the round it started last is still running.
 */

const STORAGE_KEY: string = "test-overview-auto-refresh-interval";
const OTHER_STORAGE_KEY: string = "other-overview-auto-refresh-interval";
const NOW: Date = new Date("2026-12-01T12:00:00.000Z");

interface ProbeProps {
  onRefresh: () => void | Promise<void>;
  storageKey?: string | undefined;
  defaultInterval?: AutoRefreshInterval | undefined;
}

let latest: UseAutoRefreshResult | null = null;

function AutoRefreshProbe(props: ProbeProps): React.ReactElement {
  latest = useAutoRefresh({
    storageKey: props.storageKey ?? STORAGE_KEY,
    onRefresh: props.onRefresh,
    defaultInterval: props.defaultInterval,
  });

  return <div data-testid="interval">{latest.autoRefreshInterval}</div>;
}

function shownInterval(): string {
  return screen.getByTestId("interval").textContent || "";
}

function choose(interval: AutoRefreshInterval): void {
  act(() => {
    latest!.setAutoRefreshInterval(interval);
  });
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
  });
}

// Lets a settled round's promise reach the timer.
async function settle(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  tickOnTheInterval();
  window.localStorage.clear();
  latest = null;
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
  window.localStorage.clear();
});

describe("the interval a page starts on", () => {
  test("is 30 seconds when the person never chose one for the page", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    expect(shownInterval()).toBe(AutoRefreshInterval.THIRTY_SECONDS);

    await advance(29_999);
    expect(onRefresh).not.toHaveBeenCalled();
    await advance(1);
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  test("is the one the person chose for this page, under the page's own name, whatever another page keeps", async () => {
    window.localStorage.setItem(STORAGE_KEY, AutoRefreshInterval.TEN_SECONDS);
    window.localStorage.setItem(
      OTHER_STORAGE_KEY,
      AutoRefreshInterval.FIVE_MINUTES,
    );
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    expect(shownInterval()).toBe(AutoRefreshInterval.TEN_SECONDS);

    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(3);
  });

  test("is the page's own default when it has one and the person chose nothing", () => {
    render(
      <AutoRefreshProbe
        onRefresh={jest.fn<() => void>()}
        defaultInterval={AutoRefreshInterval.ONE_MINUTE}
      />,
    );

    expect(shownInterval()).toBe(AutoRefreshInterval.ONE_MINUTE);
  });

  test("ignores a kept value that is no interval", () => {
    window.localStorage.setItem(STORAGE_KEY, "every-now-and-then");
    render(<AutoRefreshProbe onRefresh={jest.fn<() => void>()} />);

    expect(shownInterval()).toBe(AutoRefreshInterval.THIRTY_SECONDS);
  });

  test("Off, as the person chose it, never refreshes", async () => {
    window.localStorage.setItem(STORAGE_KEY, AutoRefreshInterval.OFF);
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(60 * 60_000);
    expect(onRefresh).not.toHaveBeenCalled();
    expect(jest.getTimerCount()).toBe(0);
  });
});

describe("choosing an interval", () => {
  test("keeps it under the page's name and times the next refresh by it", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(10_000);
    choose(AutoRefreshInterval.ONE_MINUTE);

    expect(window.localStorage.getItem(STORAGE_KEY)).toBe(
      AutoRefreshInterval.ONE_MINUTE,
    );
    expect(window.localStorage.getItem(OTHER_STORAGE_KEY)).toBeNull();
    expect(shownInterval()).toBe(AutoRefreshInterval.ONE_MINUTE);

    // Not at the 30 seconds it was on: a minute from the choice.
    await advance(59_999);
    expect(onRefresh).not.toHaveBeenCalled();
    await advance(1);
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  test("Off stops the refreshes at once, and a new pick starts them again", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(1);

    choose(AutoRefreshInterval.OFF);
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe("off");
    await advance(10 * 60_000);
    expect(onRefresh).toHaveBeenCalledTimes(1);

    choose(AutoRefreshInterval.FIVE_SECONDS);
    await advance(5_000);
    expect(onRefresh).toHaveBeenCalledTimes(2);
  });

  test("is what the page starts on the next time it opens", () => {
    const first: ReturnType<typeof render> = render(
      <AutoRefreshProbe onRefresh={jest.fn<() => void>()} />,
    );
    choose(AutoRefreshInterval.FIFTEEN_MINUTES);
    first.unmount();

    render(<AutoRefreshProbe onRefresh={jest.fn<() => void>()} />);
    expect(shownInterval()).toBe(AutoRefreshInterval.FIFTEEN_MINUTES);
  });
});

describe("a tab that is hidden", () => {
  test("refreshes nothing for ten minutes; shown again, it refreshes once at once, then on its interval", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(1);

    await setTabVisibility("hidden");
    await advance(10 * 60_000);
    expect(onRefresh).toHaveBeenCalledTimes(1);
    expect(jest.getTimerCount()).toBe(0);

    await setTabVisibility("visible");
    expect(onRefresh).toHaveBeenCalledTimes(2);

    // One catch-up, not the twenty ticks it missed; the next on the interval.
    await advance(29_999);
    expect(onRefresh).toHaveBeenCalledTimes(2);
    await advance(1);
    expect(onRefresh).toHaveBeenCalledTimes(3);
  });

  test("hidden for less than the interval, it catches up with nothing: the refresh comes when the interval since the last is up", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(10_000);
    await setTabVisibility("hidden");
    await advance(5_000);
    await setTabVisibility("visible");
    expect(onRefresh).not.toHaveBeenCalled();

    await advance(14_999);
    expect(onRefresh).not.toHaveBeenCalled();
    await advance(1);
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  test("a page opened in a hidden tab waits until it is shown", async () => {
    await setTabVisibility("hidden");
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(10 * 60_000);
    expect(onRefresh).not.toHaveBeenCalled();

    await setTabVisibility("visible");
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  test("with auto-refresh Off, coming back refreshes nothing", async () => {
    window.localStorage.setItem(STORAGE_KEY, AutoRefreshInterval.OFF);
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await setTabVisibility("hidden");
    await advance(10 * 60_000);
    await setTabVisibility("visible");
    expect(onRefresh).not.toHaveBeenCalled();
  });
});

describe("a round slower than the interval", () => {
  test("is never overlapped: the ticks while it runs are skipped, and the one after it lands refreshes again", async () => {
    const rounds: Array<Deferred<void>> = [];
    const onRefresh: Mock<() => Promise<void>> = jest.fn((): Promise<void> => {
      const round: Deferred<void> = deferred<void>();
      rounds.push(round);
      return round.promise;
    });
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(1);

    // Three ticks come and go while the round runs.
    await advance(90_000);
    expect(onRefresh).toHaveBeenCalledTimes(1);

    rounds[0]!.resolve();
    await settle();
    expect(onRefresh).toHaveBeenCalledTimes(1);

    // The skipped ticks are not made up for: the next one refreshes once.
    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(2);
  });

  test("that fails lets the next tick refresh again", async () => {
    const rounds: Array<Deferred<void>> = [];
    const onRefresh: Mock<() => Promise<void>> = jest.fn((): Promise<void> => {
      const round: Deferred<void> = deferred<void>();
      rounds.push(round);
      return round.promise;
    });
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(30_000);
    rounds[0]!.reject(new Error("The analytics store did not answer."));
    await settle();

    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(2);
  });

  test("still running when a hidden tab is shown again is left to land: no catch-up on top of it", async () => {
    const rounds: Array<Deferred<void>> = [];
    const onRefresh: Mock<() => Promise<void>> = jest.fn((): Promise<void> => {
      const round: Deferred<void> = deferred<void>();
      rounds.push(round);
      return round.promise;
    });
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(30_000);
    await setTabVisibility("hidden");
    await advance(5 * 60_000);
    await setTabVisibility("visible");
    expect(onRefresh).toHaveBeenCalledTimes(1);

    rounds[0]!.resolve();
    await settle();
    await advance(30_000);
    expect(onRefresh).toHaveBeenCalledTimes(2);
  });

  test("a page that refreshes without a promise is refreshed on every tick", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={onRefresh} />);

    await advance(90_000);
    expect(onRefresh).toHaveBeenCalledTimes(3);
  });
});

describe("each tick", () => {
  test("calls the page's newest refresh, never one a render left behind", async () => {
    const first: Mock<() => void> = jest.fn<() => void>();
    const second: Mock<() => void> = jest.fn<() => void>();
    const view: ReturnType<typeof render> = render(
      <AutoRefreshProbe onRefresh={first} />,
    );

    await advance(10_000);
    view.rerender(<AutoRefreshProbe onRefresh={second} />);

    // A new refresh does not restart the timer: 30 seconds from the mount.
    await advance(20_000);
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledTimes(1);
  });

  test("comes up to 10% either side of the interval, so tabs opened together do not refresh in step", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0);
    const early: Mock<() => void> = jest.fn<() => void>();
    const earlyView: ReturnType<typeof render> = render(
      <AutoRefreshProbe onRefresh={early} />,
    );
    await advance(26_999);
    expect(early).not.toHaveBeenCalled();
    await advance(1);
    expect(early).toHaveBeenCalledTimes(1);
    earlyView.unmount();

    jest.spyOn(Math, "random").mockReturnValue(1);
    const late: Mock<() => void> = jest.fn<() => void>();
    render(<AutoRefreshProbe onRefresh={late} />);
    await advance(32_999);
    expect(late).not.toHaveBeenCalled();
    await advance(1);
    expect(late).toHaveBeenCalledTimes(1);
  });

  test("stops when the page goes away", async () => {
    const onRefresh: Mock<() => void> = jest.fn<() => void>();
    const view: ReturnType<typeof render> = render(
      <AutoRefreshProbe onRefresh={onRefresh} />,
    );

    view.unmount();
    expect(jest.getTimerCount()).toBe(0);
    await advance(10 * 60_000);
    expect(onRefresh).not.toHaveBeenCalled();
  });
});
