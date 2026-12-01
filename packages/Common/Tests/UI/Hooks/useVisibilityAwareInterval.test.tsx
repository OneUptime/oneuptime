import useVisibilityAwareInterval, {
  computeJitteredDelayMs,
  DEFAULT_POLL_JITTER_RATIO,
} from "../../../UI/Hooks/useVisibilityAwareInterval";
import "@testing-library/jest-dom";
import { act, render } from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";

interface ProbeProps {
  callback: () => void | Promise<void>;
  intervalMs: number | null;
  jitterRatio?: number | undefined;
  immediate?: boolean | undefined;
  enabled?: boolean | undefined;
  random?: (() => number) | undefined;
}

const IntervalProbe: FunctionComponent<ProbeProps> = (
  props: ProbeProps,
): ReactElement => {
  useVisibilityAwareInterval(props.callback, props.intervalMs, {
    jitterRatio: props.jitterRatio,
    immediate: props.immediate,
    enabled: props.enabled,
    random: props.random,
  });

  return <div data-testid="interval-probe" />;
};

function setDocumentVisibility(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => {
      return state;
    },
  });
}

function dispatchVisibilityChange(state: "visible" | "hidden"): void {
  setDocumentVisibility(state);
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

function advance(ms: number): void {
  act(() => {
    jest.advanceTimersByTime(ms);
  });
}

describe("computeJitteredDelayMs", () => {
  test("applies ±10% jitter by default", () => {
    expect(DEFAULT_POLL_JITTER_RATIO).toBe(0.1);
    expect(
      computeJitteredDelayMs(10000, DEFAULT_POLL_JITTER_RATIO, () => {
        return 0;
      }),
    ).toBe(9000);
    expect(
      computeJitteredDelayMs(10000, DEFAULT_POLL_JITTER_RATIO, () => {
        return 0.5;
      }),
    ).toBe(10000);
    expect(
      computeJitteredDelayMs(10000, DEFAULT_POLL_JITTER_RATIO, () => {
        return 1;
      }),
    ).toBe(11000);
  });

  test("returns exact interval when jitterRatio is 0", () => {
    const rng: Mock<() => number> = jest.fn(() => {
      return 0.99;
    });
    expect(computeJitteredDelayMs(30000, 0, rng)).toBe(30000);
    expect(rng).not.toHaveBeenCalled();
  });

  test("clamps out-of-range random values and non-positive intervals", () => {
    expect(
      computeJitteredDelayMs(10000, 0.1, () => {
        return -5;
      }),
    ).toBe(9000);
    expect(
      computeJitteredDelayMs(10000, 0.1, () => {
        return 5;
      }),
    ).toBe(11000);
    expect(computeJitteredDelayMs(0, 0.1)).toBe(0);
    expect(computeJitteredDelayMs(-100, 0.1)).toBe(0);
  });
});

describe("useVisibilityAwareInterval", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    jest.setSystemTime(new Date("2026-06-01T12:00:00.000Z"));
    setDocumentVisibility("visible");
  });

  afterEach(() => {
    jest.useRealTimers();
    setDocumentVisibility("visible");
    jest.restoreAllMocks();
  });

  test("does not schedule timers when intervalMs is null or enabled is false", () => {
    const cb: Mock<() => void | Promise<void>> = jest.fn();

    const view: ReturnType<typeof render> = render(
      <IntervalProbe callback={cb} intervalMs={null} />,
    );
    expect(jest.getTimerCount()).toBe(0);
    advance(60000);
    expect(cb).not.toHaveBeenCalled();

    view.rerender(
      <IntervalProbe callback={cb} intervalMs={10000} enabled={false} />,
    );
    expect(jest.getTimerCount()).toBe(0);
    advance(60000);
    expect(cb).not.toHaveBeenCalled();
  });

  test("applies jitter bounds via chained timeouts", () => {
    const cb: Mock<() => void | Promise<void>> = jest.fn();
    const values: Array<number> = [0, 1, 0.5]; // 9000ms, 11000ms, 10000ms
    let idx: number = 0;

    render(
      <IntervalProbe
        callback={cb}
        intervalMs={10000}
        jitterRatio={0.1}
        random={() => {
          const val: number = values[idx % values.length]!;
          idx++;
          return val;
        }}
      />,
    );

    // First cycle is 9000ms (random = 0 -> -10%).
    advance(8999);
    expect(cb).toHaveBeenCalledTimes(0);
    advance(1);
    expect(cb).toHaveBeenCalledTimes(1);

    // Second cycle is 11000ms (random = 1 -> +10%).
    advance(10999);
    expect(cb).toHaveBeenCalledTimes(1);
    advance(1);
    expect(cb).toHaveBeenCalledTimes(2);

    // Third cycle is 10000ms (random = 0.5 -> 0%).
    advance(9999);
    expect(cb).toHaveBeenCalledTimes(2);
    advance(1);
    expect(cb).toHaveBeenCalledTimes(3);
  });

  test("pauses while document is hidden and fires one catch-up tick on becoming visible after interval elapses", () => {
    const cb: Mock<() => void | Promise<void>> = jest.fn();

    render(<IntervalProbe callback={cb} intervalMs={10000} jitterRatio={0} />);

    expect(jest.getTimerCount()).toBe(1);

    // Hide the tab after 2 seconds.
    advance(2000);
    dispatchVisibilityChange("hidden");
    expect(jest.getTimerCount()).toBe(0);

    // Stay hidden for 5 minutes — zero callbacks should fire.
    advance(5 * 60 * 1000);
    expect(cb).not.toHaveBeenCalled();
    expect(jest.getTimerCount()).toBe(0);

    // Return to visible — one immediate catch-up tick fires and next cycle schedules.
    dispatchVisibilityChange("visible");
    expect(cb).toHaveBeenCalledTimes(1);
    expect(jest.getTimerCount()).toBe(1);

    // Next tick arrives after one full interval.
    advance(10000);
    expect(cb).toHaveBeenCalledTimes(2);
  });

  test("resumes with remaining time without immediate catch-up when hidden briefly", () => {
    const cb: Mock<() => void | Promise<void>> = jest.fn();

    render(<IntervalProbe callback={cb} intervalMs={10000} jitterRatio={0} />);

    advance(3000);
    dispatchVisibilityChange("hidden");

    advance(2000); // Total elapsed since start = 5000ms < 10000ms.
    dispatchVisibilityChange("visible");

    expect(cb).not.toHaveBeenCalled();
    expect(jest.getTimerCount()).toBe(1);

    advance(4999);
    expect(cb).not.toHaveBeenCalled();
    advance(1);
    expect(cb).toHaveBeenCalledTimes(1);
  });

  test("skips overlapping ticks while an async callback Promise is still in-flight", async () => {
    let resolvePending: (() => void) | null = null;
    const cb: Mock<() => Promise<void>> = jest.fn(() => {
      return new Promise<void>((resolve: () => void) => {
        resolvePending = resolve;
      });
    });

    render(<IntervalProbe callback={cb} intervalMs={10000} jitterRatio={0} />);

    // First tick fires and remains pending.
    advance(10000);
    expect(cb).toHaveBeenCalledTimes(1);

    // Next three intervals pass while the first Promise is still pending.
    advance(30000);
    expect(cb).toHaveBeenCalledTimes(1);

    // Resolve the pending Promise and flush microtasks.
    await act(async () => {
      resolvePending?.();
      await Promise.resolve();
    });

    // Next tick fires normally.
    advance(10000);
    expect(cb).toHaveBeenCalledTimes(2);
  });

  test("clears in-flight guard even when an async callback rejects", async () => {
    let rejectPending: ((err: Error) => void) | null = null;
    const cb: Mock<() => Promise<void>> = jest.fn(() => {
      return new Promise<void>(
        (_resolve: () => void, reject: (err: Error) => void) => {
          rejectPending = reject;
        },
      );
    });

    render(<IntervalProbe callback={cb} intervalMs={10000} jitterRatio={0} />);

    advance(10000);
    expect(cb).toHaveBeenCalledTimes(1);

    await act(async () => {
      rejectPending?.(new Error("boom"));
      await Promise.resolve();
    });

    advance(10000);
    expect(cb).toHaveBeenCalledTimes(2);
  });

  test("always calls the latest callback without resetting the timer on re-render", () => {
    const first: Mock<() => void> = jest.fn();
    const second: Mock<() => void> = jest.fn();

    const view: ReturnType<typeof render> = render(
      <IntervalProbe callback={first} intervalMs={10000} jitterRatio={0} />,
    );

    advance(7000);
    view.rerender(
      <IntervalProbe callback={second} intervalMs={10000} jitterRatio={0} />,
    );

    // Remaining 3000ms complete without resetting the timer.
    advance(3000);
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledTimes(1);
  });

  test("supports immediate mode and delays immediate tick until visible if mounted hidden", () => {
    const cb: Mock<() => void | Promise<void>> = jest.fn();
    setDocumentVisibility("hidden");

    render(
      <IntervalProbe
        callback={cb}
        intervalMs={10000}
        jitterRatio={0}
        immediate={true}
      />,
    );

    expect(cb).not.toHaveBeenCalled();
    expect(jest.getTimerCount()).toBe(0);

    dispatchVisibilityChange("visible");
    expect(cb).toHaveBeenCalledTimes(1);
    expect(jest.getTimerCount()).toBe(1);
  });

  test("cleans up timers and visibilitychange listener on unmount", () => {
    const cb: Mock<() => void | Promise<void>> = jest.fn();
    const removeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      document,
      "removeEventListener",
    );

    const view: ReturnType<typeof render> = render(
      <IntervalProbe callback={cb} intervalMs={10000} jitterRatio={0} />,
    );

    view.unmount();

    expect(jest.getTimerCount()).toBe(0);
    expect(removeSpy).toHaveBeenCalledWith(
      "visibilitychange",
      expect.any(Function),
    );

    dispatchVisibilityChange("hidden");
    advance(60000);
    dispatchVisibilityChange("visible");
    expect(cb).not.toHaveBeenCalled();
  });
});
