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
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { Red, Yellow } from "../../../Types/BrandColors";
import IconProp from "../../../Types/Icon/IconProp";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import { EMPTY_KEYBOARD_SEQUENCE_STATE } from "../../../UI/Utils/GlobalKeyboardShortcut";
import {
  measurePageTop,
  PAGE_TOP_HEIGHT_VARIABLE,
  PageTopPart,
} from "../../../UI/Utils/PageTop";
import { StateListType } from "../../../Utils/StateOrder";
import EventStatusPanel, {
  EventStateAction,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { EVENT_HEADER_TEST_IDS } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import { EVENT_STICKY_COMMAND_BAR_TEST_IDS } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStickyCommandBar";
import useEventTriageShortcuts, {
  EVENT_TRIAGE_KEYS,
  EventTriageKeyAction,
  EventTriageKeyResolution,
  resolveEventTriageKeyPress,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useEventTriageShortcuts";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en" },
      };
    },
  };
});

interface MockObserverRecord {
  callback: IntersectionObserverCallback;
  disconnect: MockFunction;
  target?: Element | undefined;
  options?: IntersectionObserverInit | undefined;
}

describe("3 AM keyboard triage resolver & hook (#11992)", () => {
  afterEach(() => {
    cleanup();
  });

  test.each([
    ["a", EventTriageKeyAction.Acknowledge],
    ["n", EventTriageKeyAction.NextState],
    ["r", EventTriageKeyAction.Resolve],
    ["u", EventTriageKeyAction.PostUpdate],
    // With Caps Lock on.
    ["N", EventTriageKeyAction.NextState],
    ["x", EventTriageKeyAction.None],
  ])(
    "resolves %s when unfocused and not in a g-navigation sequence",
    (key: string, action: EventTriageKeyAction) => {
      expect(
        resolveEventTriageKeyPress({
          event: { key: key },
          isDialogOpen: false,
          isOverlayOpen: false,
          sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
          now: 1000,
        }).action,
      ).toBe(action);
    },
  );

  test("gives each action a key of its own, spelled as the buttons show it", () => {
    expect(EVENT_TRIAGE_KEYS).toEqual({
      Acknowledge: "A",
      NextState: "N",
      Resolve: "R",
      PostUpdate: "U",
    });
  });

  test("does not hijack g then a (Go to Alerts) sequence", () => {
    const afterG: EventTriageKeyResolution = resolveEventTriageKeyPress({
      event: { key: "g" },
      isDialogOpen: false,
      isOverlayOpen: false,
      sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
      now: 1000,
    });
    expect(afterG.action).toBe(EventTriageKeyAction.None);

    const afterA: EventTriageKeyResolution = resolveEventTriageKeyPress({
      event: { key: "a" },
      isDialogOpen: false,
      isOverlayOpen: false,
      sequenceState: afterG.sequenceState,
      now: 1400,
    });
    expect(afterA.action).toBe(EventTriageKeyAction.None);

    // After the sequence finishes, a standalone A triggers Acknowledge again.
    const nextA: EventTriageKeyResolution = resolveEventTriageKeyPress({
      event: { key: "a" },
      isDialogOpen: false,
      isOverlayOpen: false,
      sequenceState: afterA.sequenceState,
      now: 1800,
    });
    expect(nextA.action).toBe(EventTriageKeyAction.Acknowledge);
  });

  const ACKNOWLEDGE: EventStateAction = {
    stateId: "acknowledged",
    label: "Acknowledge",
    buttonStyle: ButtonStyleType.PRIMARY,
    shortcutKey: "A",
  };
  const MARK_AS_STABLE: EventStateAction = {
    stateId: "stable",
    label: "Mark as Stable",
    buttonStyle: ButtonStyleType.PRIMARY,
    shortcutKey: "N",
  };
  const RESOLVE: EventStateAction = {
    stateId: "resolved",
    label: "Resolve",
    buttonStyle: ButtonStyleType.OUTLINE,
    shortcutKey: "R",
  };

  test("suppresses shortcuts inside inputs, textareas, contenteditable, modals, menus, and modifier chords", () => {
    const onStateAction: MockFunction = getJestMockFunction();
    const onPostUpdate: MockFunction = getJestMockFunction();

    const Harness: React.FunctionComponent<{
      showModal?: boolean;
      showMenu?: boolean;
    }> = (props: { showModal?: boolean; showMenu?: boolean }): ReactElement => {
      useEventTriageShortcuts({
        stateActions: [ACKNOWLEDGE, RESOLVE],
        onStateAction,
        onPostUpdate,
      });

      return (
        <div>
          <input data-testid="text-input" />
          <textarea data-testid="text-area" />
          <div contentEditable={true} data-testid="rich-editor">
            <p data-testid="rich-editor-child">Editing note</p>
          </div>
          {props.showModal && (
            <div role="dialog" aria-modal="true">
              Modal open
            </div>
          )}
          {props.showMenu && <div role="menu">Menu open</div>}
        </div>
      );
    };

    const view: RenderResult = render(<Harness />);

    // Plain keypresses on document.body trigger all 3 actions.
    fireEvent.keyDown(document.body, { key: "a" });
    fireEvent.keyDown(document.body, { key: "r" });
    fireEvent.keyDown(document.body, { key: "u" });
    expect(onStateAction.mock.calls).toEqual([["acknowledged"], ["resolved"]]);
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // Inside input, textarea, and child of contenteditable: suppressed.
    fireEvent.keyDown(screen.getByTestId("text-input"), { key: "a" });
    fireEvent.keyDown(screen.getByTestId("text-area"), { key: "r" });
    fireEvent.keyDown(screen.getByTestId("rich-editor-child"), { key: "u" });
    // Modifier chords & repeated keydown: suppressed.
    fireEvent.keyDown(document.body, { key: "a", ctrlKey: true });
    fireEvent.keyDown(document.body, { key: "r", metaKey: true });
    fireEvent.keyDown(document.body, { key: "u", repeat: true });
    expect(onStateAction).toHaveBeenCalledTimes(2);
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // While a modal dialog is open: suppressed.
    view.rerender(<Harness showModal={true} />);
    fireEvent.keyDown(document.body, { key: "a" });
    fireEvent.keyDown(document.body, { key: "r" });
    fireEvent.keyDown(document.body, { key: "u" });
    expect(onStateAction).toHaveBeenCalledTimes(2);
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // While a dropdown menu is open: suppressed.
    view.rerender(<Harness showMenu={true} />);
    fireEvent.keyDown(document.body, { key: "a" });
    expect(onStateAction).toHaveBeenCalledTimes(2);
  });

  /*
   * A key presses the button that shows it, and nothing when no button on
   * the page does; N presses the main button, whatever it says (#16340).
   */
  describe("each key presses its button", () => {
    const onStateAction: MockFunction = getJestMockFunction();

    const Harness: React.FunctionComponent<{
      stateActions: Array<EventStateAction>;
      isEnabled?: boolean;
    }> = (props: {
      stateActions: Array<EventStateAction>;
      isEnabled?: boolean;
    }): ReactElement => {
      useEventTriageShortcuts({
        isEnabled: props.isEnabled,
        stateActions: props.stateActions,
        onStateAction,
      });

      return <div />;
    };

    beforeEach(() => {
      onStateAction.mockClear();
    });

    test("N moves an acknowledged record into the project's next state, R still resolves it", () => {
      render(<Harness stateActions={[MARK_AS_STABLE, RESOLVE]} />);

      fireEvent.keyDown(document.body, { key: "n" });
      expect(onStateAction.mock.calls).toEqual([["stable"]]);

      fireEvent.keyDown(document.body, { key: "r" });
      expect(onStateAction.mock.calls).toEqual([["stable"], ["resolved"]]);
    });

    test("N is the main button in a project with no states of its own too: Acknowledge, then Resolve", () => {
      const view: RenderResult = render(
        <Harness stateActions={[ACKNOWLEDGE, RESOLVE]} />,
      );

      fireEvent.keyDown(document.body, { key: "n" });
      expect(onStateAction.mock.calls).toEqual([["acknowledged"]]);

      view.rerender(<Harness stateActions={[RESOLVE]} />);
      fireEvent.keyDown(document.body, { key: "n" });
      expect(onStateAction.mock.calls).toEqual([
        ["acknowledged"],
        ["resolved"],
      ]);
    });

    test("A does nothing once the record is acknowledged", () => {
      render(<Harness stateActions={[MARK_AS_STABLE, RESOLVE]} />);

      fireEvent.keyDown(document.body, { key: "a" });
      expect(onStateAction).not.toHaveBeenCalled();
    });

    test("nothing without a button to press, or while the page is busy", () => {
      const view: RenderResult = render(<Harness stateActions={[]} />);

      for (const key of ["a", "n", "r"]) {
        fireEvent.keyDown(document.body, { key: key });
      }

      view.rerender(
        <Harness stateActions={[MARK_AS_STABLE, RESOLVE]} isEnabled={false} />,
      );

      for (const key of ["a", "n", "r"]) {
        fireEvent.keyDown(document.body, { key: key });
      }

      expect(onStateAction).not.toHaveBeenCalled();
    });
  });
});

describe("EventStatusPanel sticky command bar on scroll (#11992)", () => {
  const originalIntersectionObserver: typeof globalThis.IntersectionObserver =
    globalThis.IntersectionObserver;
  let observerRecord: MockObserverRecord | null = null;

  beforeEach(() => {
    observerRecord = null;
    class MockIntersectionObserver {
      private disconnectMock: MockFunction = getJestMockFunction();

      public constructor(
        callback: IntersectionObserverCallback,
        options?: IntersectionObserverInit,
      ) {
        observerRecord = {
          callback,
          disconnect: this.disconnectMock,
          options,
        };
      }

      public observe(target: Element): void {
        observerRecord!.target = target;
      }
      public unobserve(): void {}
      public disconnect(): void {
        this.disconnectMock();
      }
      public takeRecords(): Array<IntersectionObserverEntry> {
        return [];
      }
    }

    (globalThis as unknown as Record<string, unknown>)["IntersectionObserver"] =
      MockIntersectionObserver;
  });

  afterEach(() => {
    cleanup();
    (globalThis as unknown as Record<string, unknown>)["IntersectionObserver"] =
      originalIntersectionObserver;
  });

  test("shows sticky command bar below app header when scrolled past panel and triggers 1-click actions", () => {
    const onActionClick: MockFunction = getJestMockFunction();
    const onPostUpdate: MockFunction = getJestMockFunction();
    const onJoinCall: MockFunction = getJestMockFunction();

    const { unmount } = render(
      <EventStatusPanel
        identifier="INC-42"
        stateList={StateListType.IncidentState}
        states={[
          { id: "s1", name: "Investigating", color: Red, order: 1 },
          { id: "s2", name: "Acknowledged", color: Yellow, order: 2 },
        ]}
        currentStateId="s1"
        severity={{ name: "Critical", color: Red }}
        durationStartsAt={new Date(Date.now() - 10 * 60 * 1000)}
        actions={[
          {
            id: "incident-acknowledge-btn",
            stateId: "s2",
            label: "Acknowledge",
            icon: IconProp.Check,
            buttonStyle: ButtonStyleType.PRIMARY,
            shortcutKey: "A",
          },
        ]}
        secondaryActions={[
          {
            id: "incident-post-update-btn",
            label: "Post Update",
            icon: IconProp.Chat,
            shortcutKey: "U",
            onClick: onPostUpdate,
          },
          {
            id: "join-video-call",
            label: "Join call",
            icon: IconProp.VideoCamera,
            onClick: onJoinCall,
          },
        ]}
        onActionClick={onActionClick}
      />,
    );

    // Hidden before scroll.
    expect(
      screen.queryByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.bar),
    ).toBeNull();
    expect(observerRecord).not.toBeNull();

    /*
     * What is watched is as tall as the card, and stands higher by as much as
     * the top of the window is covered. So it leaves the window as the card's
     * foot goes behind the top bar, whatever height that has by then: nothing
     * is read once and kept (#22181). All of the card's height, since a jump
     * to the end of a phone's page takes a mark at the foot alone from below
     * the window to above it, which no browser tells: the bar never came.
     */
    const mark: HTMLElement = screen.getByTestId(
      EVENT_HEADER_TEST_IDS.scrollMark,
    );
    expect(observerRecord!.target).toBe(mark);
    expect(observerRecord!.options).toBeUndefined();
    expect(screen.getByTestId(EVENT_HEADER_TEST_IDS.header)).toContainElement(
      mark,
    );
    expect(mark).toHaveClass("absolute", "h-full");
    expect(mark).toHaveStyle({
      top: `calc(-1 * var(${PAGE_TOP_HEIGHT_VARIABLE}, 0px))`,
    });

    // Still below the window: stays hidden.
    act(() => {
      observerRecord!.callback(
        [
          {
            isIntersecting: false,
            boundingClientRect: { top: 400 } as DOMRectReadOnly,
          } as IntersectionObserverEntry,
        ],
        {} as IntersectionObserver,
      );
    });
    expect(
      screen.queryByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.bar),
    ).toBeNull();

    // Header scrolled above viewport: sticky command bar appears.
    act(() => {
      observerRecord!.callback(
        [
          {
            isIntersecting: false,
            boundingClientRect: { top: -180 } as DOMRectReadOnly,
          } as IntersectionObserverEntry,
        ],
        {} as IntersectionObserver,
      );
    });

    const bar: HTMLElement = screen.getByTestId(
      EVENT_STICKY_COMMAND_BAR_TEST_IDS.bar,
    );
    /*
     * Right under the top bar. An episode's and a maintenance event's pages
     * keep their blocks apart by margins, and one of those moved the bar
     * down, with the page showing through between the two.
     */
    expect(bar).toHaveStyle({
      top: "var(--app-top-bar-height, 0px)",
      margin: "0px",
    });
    expect(
      within(bar).getByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.identifier),
    ).toHaveTextContent("INC-42");
    // What it is called stands in the top bar, whole (RecordNameStaysInSight).
    expect(bar).not.toHaveTextContent("Checkout API returning 502s");
    expect(
      within(bar).getByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.duration),
    ).toBeInTheDocument();

    fireEvent.click(within(bar).getByTestId("sticky-incident-acknowledge-btn"));
    expect(onActionClick).toHaveBeenCalledWith("s2");

    fireEvent.click(within(bar).getByTestId("sticky-incident-post-update-btn"));
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    fireEvent.click(within(bar).getByTestId("sticky-join-video-call"));
    expect(onJoinCall).toHaveBeenCalledTimes(1);

    // Scrolling back into view hides the sticky command bar.
    act(() => {
      observerRecord!.callback(
        [
          {
            isIntersecting: true,
            boundingClientRect: { top: 20 } as DOMRectReadOnly,
          } as IntersectionObserverEntry,
        ],
        {} as IntersectionObserver,
      );
    });
    expect(
      screen.queryByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.bar),
    ).toBeNull();

    unmount();
    expect(observerRecord!.disconnect).toHaveBeenCalledTimes(1);
  });

  /*
   * #22181: the side menu and a long table's header stick right under the top
   * bar, where this one comes in, and it covered the top of the menu and the
   * header on every incident scrolled down.
   */
  test("what sticks to the top of the page makes room for it, and has the room back", () => {
    const reach: () => string = (): string => {
      return document.documentElement.style.getPropertyValue(
        PAGE_TOP_HEIGHT_VARIABLE,
      );
    };
    const scrolledTo: (top: number) => void = (top: number): void => {
      act(() => {
        observerRecord!.callback(
          [
            {
              isIntersecting: top >= 0,
              boundingClientRect: { top: top } as DOMRectReadOnly,
            } as IntersectionObserverEntry,
          ],
          {} as IntersectionObserver,
        );
      });
    };
    // jsdom lays nothing out: every box is as tall as the bar is drawn.
    const height: PropertyDescriptor = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "offsetHeight",
    )!;
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get: (): number => {
        return 49;
      },
    });
    const topBar: HTMLElement = document.createElement("div");
    Object.defineProperty(topBar, "offsetHeight", { value: 118 });
    const topBarIsGone: () => void = measurePageTop(PageTopPart.TopBar, topBar);

    try {
      const { unmount } = render(
        <EventStatusPanel
          identifier="INC-42"
          stateList={StateListType.IncidentState}
          states={[{ id: "s1", name: "Investigating", color: Red, order: 1 }]}
          currentStateId="s1"
          actions={[]}
          onActionClick={getJestMockFunction()}
        />,
      );

      expect(reach()).toBe("118px");

      scrolledTo(-10);
      expect(reach()).toBe("167px");

      scrolledTo(20);
      expect(reach()).toBe("118px");

      // Gone with its page while it shows, it leaves no room behind it.
      scrolledTo(-10);
      unmount();
      expect(reach()).toBe("118px");
    } finally {
      topBarIsGone();
      Object.defineProperty(HTMLElement.prototype, "offsetHeight", height);
    }
  });

  /*
   * #16340: the bar's first button is named after a state of the project's
   * own, which can be any length. It squeezed the record's title out and, on
   * a phone, pushed Resolve past the edge of the screen.
   */
  test("gives way in the right order: the pills, then the main button's name, never Resolve", () => {
    const longName: string = "Mark as Waiting for customer confirmation";

    render(
      <EventStatusPanel
        identifier="INC-42"
        stateList={StateListType.IncidentState}
        states={[
          { id: "s1", name: "Investigating", color: Red, order: 1 },
          {
            id: "s2",
            name: "Waiting for customer confirmation",
            color: Yellow,
            order: 2,
          },
          { id: "s3", name: "Resolved", color: Yellow, order: 3 },
        ]}
        currentStateId="s1"
        durationStartsAt={new Date(Date.now() - 10 * 60 * 1000)}
        actions={[
          {
            id: "incident-next-state-btn",
            stateId: "s2",
            label: longName,
            icon: IconProp.ArrowCircleRight,
            buttonStyle: ButtonStyleType.PRIMARY,
            shortcutKey: "N",
          },
          {
            id: "incident-resolve-btn",
            stateId: "s3",
            label: "Resolve",
            icon: IconProp.CheckCircle,
            buttonStyle: ButtonStyleType.OUTLINE,
            shortcutKey: "R",
          },
        ]}
        secondaryActions={[
          {
            id: "incident-post-update-btn",
            label: "Post Update",
            icon: IconProp.Chat,
            shortcutKey: "U",
            onClick: getJestMockFunction(),
          },
          {
            id: "join-video-call",
            label: "Join call",
            icon: IconProp.VideoCamera,
            onClick: getJestMockFunction(),
          },
        ]}
        onActionClick={getJestMockFunction()}
      />,
    );

    act(() => {
      observerRecord!.callback(
        [
          {
            isIntersecting: false,
            boundingClientRect: { top: -180 } as DOMRectReadOnly,
          } as IntersectionObserverEntry,
        ],
        {} as IntersectionObserver,
      );
    });

    const bar: HTMLElement = screen.getByTestId(
      EVENT_STICKY_COMMAND_BAR_TEST_IDS.bar,
    );

    // The main button is cut, and its whole name is still told.
    const main: HTMLElement = within(bar).getByTestId(
      "sticky-incident-next-state-btn",
    );
    expect(main).toHaveClass("min-w-0", "max-w-56", "lg:max-w-80");
    expect(main).not.toHaveClass("shrink-0");
    expect(main).toHaveAttribute("title", longName);
    expect(within(main).getByText(longName)).toHaveClass("truncate");

    // The short word beside it stays whole.
    const resolve: HTMLElement = within(bar).getByTestId(
      "sticky-incident-resolve-btn",
    );
    expect(resolve).toHaveClass("shrink-0", "max-w-32", "sm:max-w-56");

    // The number is never cut; the pills and the duration give way before it.
    const identifier: HTMLElement = within(bar).getByTestId(
      EVENT_STICKY_COMMAND_BAR_TEST_IDS.identifier,
    );
    const givesWay: HTMLElement | null = within(bar).getByTestId(
      EVENT_STICKY_COMMAND_BAR_TEST_IDS.duration,
    ).parentElement;
    expect(identifier).toHaveClass("shrink-0");
    expect(givesWay).toHaveClass("min-w-0", "overflow-hidden");
    expect(givesWay).not.toContainElement(identifier);

    // On a phone the first other action is its icon, still named...
    const postUpdate: HTMLElement = within(bar).getByTestId(
      "sticky-incident-post-update-btn",
    );
    expect(postUpdate).not.toHaveClass("max-sm:hidden");
    expect(postUpdate).toHaveAccessibleName("Post Update");
    expect(within(postUpdate).getByText("Post Update")).toHaveClass(
      "max-sm:sr-only",
    );

    // ...and the next one waits for a wider screen.
    expect(within(bar).getByTestId("sticky-join-video-call")).toHaveClass(
      "max-sm:hidden",
    );
  });
});
