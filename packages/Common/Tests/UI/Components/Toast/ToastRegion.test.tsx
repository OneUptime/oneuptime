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
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import ToastRegion, {
  TOAST_EXIT_DURATION_IN_MS,
} from "../../../../UI/Components/Toast/ToastRegion";
import Toast, { SUCCESS_DURATION_IN_MS } from "../../../../UI/Utils/Toast";

/*
 * The toasts on the page (#9120): read out by a screen reader as they come,
 * a success gone by itself unless the reader is on it, an error kept until
 * it is closed, closed with its button or Escape, and its action run once.
 */

beforeEach(() => {
  jest.useFakeTimers();
});

afterEach(() => {
  act(() => {
    Toast.dismissAll();
  });
  cleanup();
  jest.useRealTimers();
});

describe("ToastRegion", () => {
  test("its live regions are on the page before anything is said", () => {
    render(<ToastRegion />);

    const status: HTMLElement = screen.getByTestId("toast-region-status");
    const errors: HTMLElement = screen.getByTestId("toast-region-errors");

    expect(status).toHaveAttribute("role", "status");
    expect(status).toHaveAttribute("aria-live", "polite");
    expect(errors).toHaveAttribute("role", "alert");
    expect(errors).toHaveAttribute("aria-live", "assertive");
    expect(screen.queryByTestId("toast")).not.toBeInTheDocument();
  });

  test("a success is said politely and goes by itself", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Changes saved");
    });

    expect(
      within(screen.getByTestId("toast-region-status")).getByText(
        "Changes saved",
      ),
    ).toBeInTheDocument();

    act(() => {
      jest.advanceTimersByTime(SUCCESS_DURATION_IN_MS - 1);
    });
    expect(screen.getByText("Changes saved")).toBeInTheDocument();

    act(() => {
      jest.advanceTimersByTime(1);
    });
    expect(screen.queryByText("Changes saved")).not.toBeInTheDocument();
  });

  test("an error is said at once and stays until it is closed", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.error("Couldn't pin Logs.", {
        description: <span>You need the Edit Project permission.</span>,
      });
    });

    const errors: HTMLElement = screen.getByTestId("toast-region-errors");
    expect(within(errors).getByText("Couldn't pin Logs.")).toBeInTheDocument();
    expect(
      within(errors).getByText("You need the Edit Project permission."),
    ).toBeInTheDocument();

    act(() => {
      jest.advanceTimersByTime(60 * 60 * 1000);
    });
    expect(screen.getByText("Couldn't pin Logs.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("Couldn't pin Logs.")).not.toBeInTheDocument();
  });

  test("the pointer on a toast holds it, and its time goes on once it leaves", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Changes saved");
    });

    act(() => {
      jest.advanceTimersByTime(2000);
    });
    fireEvent.mouseEnter(screen.getByTestId("toast"));
    act(() => {
      jest.advanceTimersByTime(60 * 1000);
    });
    expect(screen.getByText("Changes saved")).toBeInTheDocument();

    fireEvent.mouseLeave(screen.getByTestId("toast"));
    act(() => {
      jest.advanceTimersByTime(SUCCESS_DURATION_IN_MS - 2000 - 1);
    });
    expect(screen.getByText("Changes saved")).toBeInTheDocument();
    act(() => {
      jest.advanceTimersByTime(1);
    });
    expect(screen.queryByText("Changes saved")).not.toBeInTheDocument();
  });

  test("the focus on a toast holds it, from one of its buttons to the other", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Nightly Backup deleted", {
        action: { title: "Undo", onClick: () => {} },
      });
    });

    const action: HTMLElement = screen.getByTestId("toast-action");
    const dismiss: HTMLElement = screen.getByTestId("toast-dismiss");

    fireEvent.focus(action);
    fireEvent.blur(action, { relatedTarget: dismiss });
    fireEvent.focus(dismiss);

    act(() => {
      jest.advanceTimersByTime(60 * 1000);
    });
    expect(screen.getByText("Nightly Backup deleted")).toBeInTheDocument();
  });

  test("Escape closes the toast the focus is in, and not the dialog under it", () => {
    const onDialogKeyDown: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <div onKeyDown={onDialogKeyDown}>
        <ToastRegion />
      </div>,
    );

    act(() => {
      Toast.error("Couldn't pin Logs.");
    });

    fireEvent.keyDown(screen.getByTestId("toast-dismiss"), { key: "Escape" });

    expect(screen.queryByText("Couldn't pin Logs.")).not.toBeInTheDocument();
    expect(onDialogKeyDown).not.toHaveBeenCalled();
  });

  test("its action runs once and closes it", () => {
    const onUndo: ReturnType<typeof jest.fn> = jest.fn();
    render(<ToastRegion />);

    act(() => {
      Toast.success("Nightly Backup deleted", {
        action: { title: "Undo", onClick: onUndo },
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "Undo" }));

    expect(onUndo).toHaveBeenCalledTimes(1);
    expect(
      screen.queryByText("Nightly Backup deleted"),
    ).not.toBeInTheDocument();
  });

  test("the same words again start its time again", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Changes saved");
    });
    act(() => {
      jest.advanceTimersByTime(SUCCESS_DURATION_IN_MS - 1000);
    });
    act(() => {
      Toast.success("Changes saved");
    });
    act(() => {
      jest.advanceTimersByTime(SUCCESS_DURATION_IN_MS - 1);
    });

    expect(screen.getAllByText("Changes saved")).toHaveLength(1);

    act(() => {
      jest.advanceTimersByTime(1);
    });
    expect(screen.queryByText("Changes saved")).not.toBeInTheDocument();
  });

  test("a toast shown before the region was drawn is drawn with it", () => {
    Toast.success("Monitor created");
    render(<ToastRegion />);

    expect(screen.getByText("Monitor created")).toBeInTheDocument();
  });

  test("it is laid out by the reading direction and keeps to a phone's width", () => {
    render(<ToastRegion />);

    const region: HTMLElement = screen.getByTestId("toast-region");

    // The end of the line, not the right: the left in Arabic and Persian.
    expect(region.className).toContain("sm:end-6");
    expect(region.className).not.toMatch(/\b(right|left)-/);
    // A phone's width less its margins, above its home bar.
    expect(region.className).toContain("inset-x-4");
    expect(region.className).toContain("env(safe-area-inset-bottom)");
    // Over a dialog (z-50).
    expect(region.className).toContain("z-[60]");
  });

  test("it comes in only for a reader who has not asked for less motion", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Changes saved");
    });

    // Theme.css plays ou-animate-toast-in under prefers-reduced-motion: no-preference only.
    expect(screen.getByTestId("toast").className).toContain(
      "ou-animate-toast-in",
    );
    expect(screen.getByTestId("toast").className).not.toMatch(
      /(^|\s)(animate-|transition-all)/,
    );
  });

  test("renders a 2px CSS countdown bar that pauses while hovered or focused, and omits it on errors", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Changes saved");
      Toast.error("Couldn't save.");
    });

    const progress: HTMLElement = screen.getByTestId("toast-progress");
    expect(progress).toHaveClass("ou-toast-progress", "h-0.5", "bg-green-500");
    expect(progress).toHaveAttribute("aria-hidden", "true");
    expect(progress.style.animationDuration).toBe(
      `${SUCCESS_DURATION_IN_MS}ms`,
    );
    expect(progress.style.animationPlayState).toBe("running");

    const statusToast: HTMLElement = within(
      screen.getByTestId("toast-region-status"),
    ).getByTestId("toast");
    fireEvent.mouseEnter(statusToast);
    expect(screen.getByTestId("toast-progress").style.animationPlayState).toBe(
      "paused",
    );

    fireEvent.mouseLeave(statusToast);
    expect(screen.getByTestId("toast-progress").style.animationPlayState).toBe(
      "running",
    );

    fireEvent.focus(within(statusToast).getByTestId("toast-dismiss"));
    expect(screen.getByTestId("toast-progress").style.animationPlayState).toBe(
      "paused",
    );

    // Persistent errors have no countdown bar and carry a subtle semantic red border.
    const errorToast: HTMLElement = within(
      screen.getByTestId("toast-region-errors"),
    ).getByTestId("toast");
    expect(within(errorToast).queryByTestId("toast-progress")).toBeNull();
    expect(errorToast).toHaveClass("border-red-200");
    expect(statusToast).toHaveClass("border-gray-200");
  });

  test("dismiss button provides a touch-friendly 44px hit target and hover ground", () => {
    render(<ToastRegion />);

    act(() => {
      Toast.success("Changes saved");
    });

    const dismiss: HTMLElement = screen.getByTestId("toast-dismiss");
    expect(dismiss).toHaveClass(
      "hover:bg-gray-100",
      "[@media(pointer:coarse)]:min-h-11",
      "[@media(pointer:coarse)]:min-w-11",
    );
  });

  test("plays a smooth exit animation when prefers-reduced-motion: no-preference matches", () => {
    const originalMatchMedia: typeof window.matchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => {
        return {
          matches: query === "(prefers-reduced-motion: no-preference)",
          media: query,
          onchange: null,
          addListener: jest.fn(),
          removeListener: jest.fn(),
          addEventListener: jest.fn(),
          removeEventListener: jest.fn(),
          dispatchEvent: jest.fn(),
        };
      },
    });

    try {
      render(<ToastRegion />);

      act(() => {
        Toast.success("Saved with motion");
      });

      fireEvent.click(screen.getByTestId("toast-dismiss"));

      const exiting: HTMLElement = screen.getByTestId("toast");
      expect(exiting).toHaveAttribute("data-toast-exiting", "true");
      expect(exiting).toHaveAttribute("aria-hidden", "true");
      expect(exiting).toHaveClass(
        "ou-animate-toast-out",
        "pointer-events-none",
      );

      act(() => {
        jest.advanceTimersByTime(TOAST_EXIT_DURATION_IN_MS);
      });

      expect(screen.queryByText("Saved with motion")).not.toBeInTheDocument();
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatchMedia,
      });
    }
  });
});
