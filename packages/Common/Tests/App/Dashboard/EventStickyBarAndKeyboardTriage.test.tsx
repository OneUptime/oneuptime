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
import { StateListType } from "../../../Utils/StateOrder";
import EventStatusPanel from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { EVENT_STICKY_COMMAND_BAR_TEST_IDS } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStickyCommandBar";
import useEventTriageShortcuts, {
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
}

describe("3 AM keyboard triage resolver & hook (#11992)", () => {
  afterEach(() => {
    cleanup();
  });

  test("resolves A, R, and U when unfocused and not in a g-navigation sequence", () => {
    expect(
      resolveEventTriageKeyPress({
        event: { key: "a" },
        isDialogOpen: false,
        isOverlayOpen: false,
        sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
        now: 1000,
      }).action,
    ).toBe(EventTriageKeyAction.Acknowledge);

    expect(
      resolveEventTriageKeyPress({
        event: { key: "r" },
        isDialogOpen: false,
        isOverlayOpen: false,
        sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
        now: 1000,
      }).action,
    ).toBe(EventTriageKeyAction.Resolve);

    expect(
      resolveEventTriageKeyPress({
        event: { key: "u" },
        isDialogOpen: false,
        isOverlayOpen: false,
        sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
        now: 1000,
      }).action,
    ).toBe(EventTriageKeyAction.PostUpdate);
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

  test("suppresses shortcuts inside inputs, textareas, contenteditable, modals, menus, and modifier chords", () => {
    const onAcknowledge: MockFunction = getJestMockFunction();
    const onResolve: MockFunction = getJestMockFunction();
    const onPostUpdate: MockFunction = getJestMockFunction();

    const Harness: React.FunctionComponent<{
      showModal?: boolean;
      showMenu?: boolean;
    }> = (props: { showModal?: boolean; showMenu?: boolean }): ReactElement => {
      useEventTriageShortcuts({
        onAcknowledge,
        onResolve,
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
    expect(onAcknowledge).toHaveBeenCalledTimes(1);
    expect(onResolve).toHaveBeenCalledTimes(1);
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // Inside input, textarea, and child of contenteditable: suppressed.
    fireEvent.keyDown(screen.getByTestId("text-input"), { key: "a" });
    fireEvent.keyDown(screen.getByTestId("text-area"), { key: "r" });
    fireEvent.keyDown(screen.getByTestId("rich-editor-child"), { key: "u" });
    // Modifier chords & repeated keydown: suppressed.
    fireEvent.keyDown(document.body, { key: "a", ctrlKey: true });
    fireEvent.keyDown(document.body, { key: "r", metaKey: true });
    fireEvent.keyDown(document.body, { key: "u", repeat: true });
    expect(onAcknowledge).toHaveBeenCalledTimes(1);
    expect(onResolve).toHaveBeenCalledTimes(1);
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // While a modal dialog is open: suppressed.
    view.rerender(<Harness showModal={true} />);
    fireEvent.keyDown(document.body, { key: "a" });
    fireEvent.keyDown(document.body, { key: "r" });
    fireEvent.keyDown(document.body, { key: "u" });
    expect(onAcknowledge).toHaveBeenCalledTimes(1);
    expect(onResolve).toHaveBeenCalledTimes(1);
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // While a dropdown menu is open: suppressed.
    view.rerender(<Harness showMenu={true} />);
    fireEvent.keyDown(document.body, { key: "a" });
    expect(onAcknowledge).toHaveBeenCalledTimes(1);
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

      public constructor(callback: IntersectionObserverCallback) {
        observerRecord = {
          callback,
          disconnect: this.disconnectMock,
        };
      }

      public observe(): void {}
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
        title="Checkout API returning 502s across us-east-1"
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

    // Header still below viewport: stays hidden.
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
    expect(bar).toHaveStyle({ top: "var(--app-header-height, 0px)" });
    expect(
      within(bar).getByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.identifier),
    ).toHaveTextContent("INC-42");
    expect(
      within(bar).getByTestId(EVENT_STICKY_COMMAND_BAR_TEST_IDS.title),
    ).toHaveTextContent("Checkout API returning 502s across us-east-1");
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
});
