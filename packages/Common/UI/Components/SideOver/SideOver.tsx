import readAsWritten from "../IsolatedText/ReadAsWritten";
import useTranslator from "../../Utils/UseTranslator";
import { Translator } from "../../Utils/TranslateTemplate";
import Button, { ButtonStyleType } from "../Button/Button";
import { isEscapePassedOn } from "../Dropdown/DropdownEscape";
import Icon from "../Icon/Icon";
import { isDialogAside } from "../Modal/DialogAside";
import { isLinkThatLeaves, isReadOnlyField } from "../Modal/Modal";
import { LAYERED_POPOVER_CLASS_NAME } from "../Tooltip/LayeredPopover";
import { CardSurface, CardSurfaceContext } from "../Card/CardSurface";
import { CardMenuExtrasContext } from "../Card/CardMenuExtras";
import { DetailValueContext } from "../Detail/DetailValueContext";
import { TableCellContext } from "../Table/TableCellContext";
import { GlossaryMarksPage } from "../Glossary/GlossaryMarks";
import IconProp from "../../../Types/Icon/IconProp";
import { hasOpenModalDialog } from "../../Utils/GlobalKeyboardShortcut";
import { PAGE_DOCK_END_CLASS_NAME } from "../../Utils/PageDock";
import { usePageScrollLock } from "../../Utils/PageScrollLock";
import {
  getSubmitShortcutAriaKeyShortcuts,
  getSubmitShortcutHint,
  isSubmitShortcutEvent,
} from "../../Utils/SubmitShortcut";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import useTranslateValue from "../../Utils/Translation";

export enum SideOverSize {
  Small = "Small",
  Medium = "Medium",
  Large = "Large",
}

export interface ComponentProps {
  // In English, looked up here - unless isTitleTranslated says otherwise.
  title: string;
  /*
   * The title is in the reader's words already - a sentence the page built
   * around a value - or is a record's own name ("checkout-api"), and is
   * drawn as given: looked up again, a translation, or a name, that is
   * itself an English key reads as another word (#8633).
   */
  isTitleTranslated?: boolean | undefined;
  // In English, looked up here - unless isDescriptionTranslated says otherwise.
  description: string;
  // The description is in the reader's words already, drawn as given.
  isDescriptionTranslated?: boolean | undefined;
  onClose: () => void;
  onSubmit?: (() => void) | undefined;
  children: ReactElement | Array<ReactElement>;
  submitButtonDisabled?: boolean | undefined;
  submitButtonText?: string | undefined;
  // The submit button's text is in the reader's words already, drawn as given (Button's isTitleTranslated).
  isSubmitButtonTextTranslated?: boolean | undefined;
  /*
   * Spinner on the submit button, and a disable that comes with it — the same
   * affordance Modal has always forwarded to its footer. Without it a panel
   * whose submit kicks off a long job has to hand-roll a "Creating..." label
   * and remember to disable itself, which is what every such panel here did.
   */
  submitButtonIsLoading?: boolean | undefined;
  /*
   * Disables the footer's Close button. Only worth setting while the panel is
   * running something it cannot abandon: the alternative every caller reached
   * for was to no-op inside `onClose`, which leaves a live-looking button that
   * does nothing when pressed.
   *
   * Note this does NOT disable the header's × — that one stays available so a
   * panel can never trap the user.
   */
  closeButtonDisabled?: boolean | undefined;
  leftFooterElement?: ReactElement | undefined;
  size?: SideOverSize | undefined;
  /*
   * Opt out of hiding the page's scrollbar while the panel is open. Only worth
   * setting for a panel that is a permanent part of its page rather than a
   * transient drawer — every current caller wants the lock.
   */
  disablePageScrollLock?: boolean | undefined;
  /*
   * Opt out of moving focus into the panel when it first opens. Used by
   * non-modal inspector drawers beside an interactive canvas or map
   * (e.g. EntityDetailPanel) where keyboard focus should stay on the node
   * the user selected until they move into the drawer.
   */
  disableInitialFocus?: boolean | undefined;
  /*
   * Called on unmount to decide whether focus should return to the element
   * that opened the panel. Defaults to true. Return false when the drawer
   * closed because the user picked an item whose action intentionally moves
   * focus to a newly created or selected target (e.g. ComponentsModal adding
   * a workflow step that the canvas focuses next) so restoring focus to the
   * opener does not steal or cancel that hand-off.
   */
  shouldRestoreFocusOnClose?: (() => boolean) | undefined;
}

// The footer's Close button below md: as wide as its word, never squeezed.
export const SIDE_OVER_CLOSE_BUTTON_CLASS_NAME: string =
  "max-md:w-auto max-md:shrink-0";

type PortalTargetFunction = () => HTMLElement | null;

/*
 * Where the panel is appended in the DOM, not where it appears on screen — it
 * is `position: fixed` either way.
 *
 * Two reasons it cannot simply stay where the caller rendered it. First, any
 * ancestor with a z-index traps the panel in that ancestor's stacking context,
 * which is how a map's zoom toolbar (z-20) ended up painting on top of an open
 * device panel. Second, and unfixable by z-index at all: only the fullscreen
 * element's own subtree reaches the browser's top layer, so a panel appended to
 * <body> while a chart or map is fullscreen is not painted anywhere. Following
 * document.fullscreenElement keeps the panel visible in both modes.
 */
const getPortalTarget: PortalTargetFunction = (): HTMLElement | null => {
  if (typeof document === "undefined") {
    return null;
  }

  const fullscreenElement: Element | null = document.fullscreenElement;

  if (fullscreenElement instanceof HTMLElement) {
    return fullscreenElement;
  }

  return document.body;
};

const SideOver: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  let widthClass: string = "max-w-2xl";

  if (props.size === SideOverSize.Small) {
    widthClass = "max-w-2xl";
  } else if (props.size === SideOverSize.Medium) {
    widthClass = "max-w-5xl";
  } else if (props.size === SideOverSize.Large) {
    widthClass = "max-w-7xl";
  }

  const titleId: string = useId();
  const descriptionId: string = useId();
  const sideOverRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const panelRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const contentRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const contentInnerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const previouslyFocusedElementRef: React.MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(
      typeof document !== "undefined" &&
        document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null,
    );
  const onCloseRef: React.MutableRefObject<() => void> = useRef<() => void>(
    props.onClose,
  );
  onCloseRef.current = props.onClose;
  const onSubmitRef: React.MutableRefObject<(() => void) | undefined> = useRef<
    (() => void) | undefined
  >(props.onSubmit);
  onSubmitRef.current = props.onSubmit;
  const submitButtonDisabledRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(props.submitButtonDisabled));
  submitButtonDisabledRef.current = Boolean(props.submitButtonDisabled);
  const submitButtonIsLoadingRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(props.submitButtonIsLoading));
  submitButtonIsLoadingRef.current = Boolean(props.submitButtonIsLoading);
  const disableInitialFocusRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(props.disableInitialFocus));
  disableInitialFocusRef.current = Boolean(props.disableInitialFocus);
  const shouldRestoreFocusOnCloseRef: React.MutableRefObject<
    (() => boolean) | undefined
  > = useRef<(() => boolean) | undefined>(props.shouldRestoreFocusOnClose);
  shouldRestoreFocusOnCloseRef.current = props.shouldRestoreFocusOnClose;
  const didFocusEnterPanelRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  /*
   * The panel is mounted parked off the right edge and flipped into place one
   * frame later so the browser has something to transition from — the same
   * pattern Modal uses for its entrance.
   */
  const [hasEntered, setHasEntered] = useState<boolean>(false);

  /*
   * Scroll shadows on the sticky header and footer when body content overflows
   * above or below — the same scroll cues Modal uses.
   */
  const [isContentHiddenAbove, setIsContentHiddenAbove] =
    useState<boolean>(false);
  const [isContentHiddenBelow, setIsContentHiddenBelow] =
    useState<boolean>(false);

  useEffect(() => {
    const open: () => void = (): void => {
      setHasEntered(true);
    };

    const frame: number = requestAnimationFrame(open);

    /*
     * A hidden or throttled tab never runs an animation frame; the timer
     * skips the transition rather than leaving the panel offscreen.
     */
    const fallbackTimer: ReturnType<typeof setTimeout> = setTimeout(open, 80);

    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(fallbackTimer);
    };
  }, []);

  const [portalTarget, setPortalTarget] = useState<HTMLElement | null>(
    getPortalTarget,
  );

  useEffect(() => {
    const syncPortalTarget: () => void = (): void => {
      setPortalTarget(getPortalTarget());
    };

    /*
     * Re-read once on mount as well: the first render happens before the
     * browser has necessarily settled document.fullscreenElement.
     */
    syncPortalTarget();
    document.addEventListener("fullscreenchange", syncPortalTarget);

    return () => {
      document.removeEventListener("fullscreenchange", syncPortalTarget);
    };
  }, []);

  usePageScrollLock(!props.disablePageScrollLock);

  const isTopmostSideOver: () => boolean = useCallback((): boolean => {
    const root: HTMLDivElement | null = sideOverRef.current;

    if (!root) {
      return false;
    }

    const openPanels: Array<Element> = Array.from(
      document.querySelectorAll('[data-testid="side-over"]'),
    );

    return openPanels[openPanels.length - 1] === root;
  }, []);

  useEffect(() => {
    const content: HTMLDivElement | null = contentRef.current;

    if (!content) {
      return undefined;
    }

    const measure: () => void = (): void => {
      setIsContentHiddenAbove(content.scrollTop > 1);
      setIsContentHiddenBelow(
        content.scrollHeight - content.scrollTop - content.clientHeight > 1,
      );
    };

    measure();
    content.addEventListener("scroll", measure, { passive: true });

    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);

      return () => {
        content.removeEventListener("scroll", measure);
        window.removeEventListener("resize", measure);
      };
    }

    const observer: ResizeObserver = new ResizeObserver(measure);
    observer.observe(content);

    if (contentInnerRef.current) {
      observer.observe(contentInnerRef.current);
    }

    return () => {
      content.removeEventListener("scroll", measure);
      observer.disconnect();
    };
  }, []);

  /*
   * Focus management & keyboard shortcuts (Escape to close, Cmd/Ctrl+Enter to
   * submit). SideOver is non-modal (no aria-modal="true"), so every handler
   * stands down whenever an open modal dialog or a layered popover is in front.
   */
  useEffect(() => {
    const root: HTMLDivElement | null = sideOverRef.current;
    const panel: HTMLDivElement | null = panelRef.current;
    const content: HTMLDivElement | null = contentRef.current;

    if (!root || !panel) {
      return undefined;
    }

    if (
      !disableInitialFocusRef.current &&
      !hasOpenModalDialog(document) &&
      isTopmostSideOver() &&
      !(document.activeElement && root.contains(document.activeElement))
    ) {
      const bodyControls: Array<HTMLElement> = content
        ? Array.from(
            content.querySelectorAll<HTMLElement>(
              'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
            ),
          ).filter((element: HTMLElement): boolean => {
            const isRendered: boolean =
              typeof element.checkVisibility !== "function" ||
              element.checkVisibility();

            return (
              !element.hasAttribute("disabled") &&
              !element.matches(":disabled") &&
              element.getAttribute("aria-hidden") !== "true" &&
              isRendered &&
              !isLinkThatLeaves(element) &&
              !isDialogAside(element)
            );
          })
        : [];

      const firstBodyControl: HTMLElement | undefined =
        bodyControls.find((element: HTMLElement): boolean => {
          return !isReadOnlyField(element);
        }) || bodyControls[0];

      (firstBodyControl || panel).focus({ preventScroll: true });
      didFocusEnterPanelRef.current = true;
    }

    const handleFocusIn: () => void = (): void => {
      didFocusEnterPanelRef.current = true;
    };

    root.addEventListener("focusin", handleFocusIn);

    const handleKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        !isTopmostSideOver() ||
        hasOpenModalDialog(document) ||
        event.isComposing
      ) {
        return;
      }

      if (event.key === "Escape") {
        if (event.defaultPrevented && !isEscapePassedOn(event)) {
          return;
        }

        if (
          document.querySelector(`.${LAYERED_POPOVER_CLASS_NAME}`) !== null ||
          document.querySelector('[role="menu"]') !== null
        ) {
          return;
        }

        event.preventDefault();
        onCloseRef.current();
        return;
      }

      if (isSubmitShortcutEvent(event)) {
        if (
          !onSubmitRef.current ||
          submitButtonDisabledRef.current ||
          submitButtonIsLoadingRef.current
        ) {
          return;
        }

        const target: EventTarget | null = event.target;
        const isTargetedAtPanelOrDocument: boolean =
          target === null ||
          target === document ||
          target === window ||
          target === document.body ||
          target === document.documentElement ||
          Boolean(target instanceof Node && root.contains(target));

        if (!isTargetedAtPanelOrDocument) {
          return;
        }

        event.preventDefault();
        onSubmitRef.current();
      }
    };

    document.addEventListener("keydown", handleKeyDown);

    return () => {
      root.removeEventListener("focusin", handleFocusIn);
      document.removeEventListener("keydown", handleKeyDown);

      const previous: HTMLElement | null = previouslyFocusedElementRef.current;
      const active: Element | null = document.activeElement;
      const allowRestoreFocus: boolean =
        shouldRestoreFocusOnCloseRef.current === undefined
          ? true
          : shouldRestoreFocusOnCloseRef.current();
      const shouldRestoreFocus: boolean =
        allowRestoreFocus &&
        Boolean(previous?.isConnected) &&
        !hasOpenModalDialog(document) &&
        (!disableInitialFocusRef.current || didFocusEnterPanelRef.current) &&
        (!active || active === document.body || root.contains(active));

      if (shouldRestoreFocus && previous) {
        previous.focus({ preventScroll: true });
      }
    };
  }, [isTopmostSideOver]);

  const showSubmitShortcutHint: boolean = Boolean(
    props.onSubmit &&
      !props.submitButtonDisabled &&
      !props.submitButtonIsLoading,
  );

  const sideOver: ReactElement = (
    /*
     * z-30 clears every tier of page chrome (sticky headers and table headers
     * at z-10/z-20, map and log-viewer toolbars at z-20) while staying under
     * the app-wide overlays that must remain visible over a panel: the Ask
     * AI panel at z-40 (a drawer's "Explain with AI" opens it beside the
     * drawer), Modal at z-50, portalled dropdown menus at z-60.
     * Deliberately NOT z-40 — at an equal z-index document order decides,
     * and a drawer opened after Ask AI would paint over the panel it was
     * asked from.
     *
     * role="dialog" without aria-modal, because the panel genuinely is not
     * modal: everything outside it stays clickable by design (both topology
     * maps let you click straight from one node's panel to the next). Claiming
     * aria-modal also made this panel the last entry in Modal's dialog stack,
     * which silently disabled Escape, backdrop-dismissal and initial focus on
     * any Modal that was already open.
     */
    <div
      ref={sideOverRef}
      className="relative z-30"
      aria-labelledby={titleId}
      aria-describedby={props.description ? descriptionId : undefined}
      role="dialog"
      data-testid="side-over"
    >
      {/*
       * Stops short of a surface docked at the end of the window (PageDock):
       * pinned to the window's edge, this panel would open behind Ask AI.
       */}
      <div
        className={`pointer-events-none fixed inset-0 ${PAGE_DOCK_END_CLASS_NAME} flex justify-end`}
        data-testid="side-over-layer"
      >
        {/*
         * Settled state carries no transform class at all: a lingering
         * translate would make the panel the containing block for
         * position:fixed descendants (the Modal invariant).
         */}
        <div
          className={`pointer-events-auto w-full ${widthClass} transition-transform duration-200 ease-out motion-reduce:transition-none ${
            hasEntered ? "" : "translate-x-full [&:dir(rtl)]:-translate-x-full"
          }`}
        >
          <div
            ref={panelRef}
            tabIndex={-1}
            className="flex h-full flex-col border-s border-gray-200 bg-white shadow-xl focus:outline-none"
          >
            <div
              data-testid="side-over-header"
              className={`relative z-10 flex flex-shrink-0 flex-col border-b border-gray-200 bg-gray-50 px-4 py-6 transition-shadow duration-200 sm:px-6 ${
                isContentHiddenAbove
                  ? "shadow-[0_6px_10px_-10px_var(--ou-modal-scroll-shadow,rgb(15_23_42_/_0.35))]"
                  : ""
              }`}
            >
              <div className="flex items-start justify-between space-x-3">
                <div className="space-y-1">
                  <h2
                    className="text-lg font-medium text-gray-900"
                    id={titleId}
                    data-testid="side-over-title"
                  >
                    {props.isTitleTranslated
                      ? props.title
                      : translateString(props.title) ?? props.title}
                  </h2>
                  {/* A panel with nothing to add under its title says nothing. */}
                  {props.description ? (
                    <p
                      className="text-sm text-gray-500"
                      id={descriptionId}
                      data-testid="side-over-description"
                    >
                      {readAsWritten(
                        props.isDescriptionTranslated
                          ? props.description
                          : translateString(props.description) ??
                              props.description,
                        translator.language,
                      )}
                    </p>
                  ) : (
                    <></>
                  )}
                </div>
                <div className="flex h-7 items-center">
                  <button
                    onClick={() => {
                      props.onClose();
                    }}
                    type="button"
                    title={translateString("Close panel")}
                    data-testid="close-button"
                    className="-me-1.5 -mt-0.5 inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-gray-400 transition-colors duration-150 ease-out hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11"
                  >
                    <span className="sr-only">
                      {translateString("Close panel")}
                    </span>

                    <Icon className="h-5 w-5" icon={IconProp.Close} />
                  </button>
                </div>
              </div>
            </div>
            {/*
             * overflow-y-auto, not overflow-y-scroll: `scroll` paints a dead
             * track down the panel's right edge even when the content fits,
             * immediately beside the page's own scrollbar, which reads as the
             * page scrollbar bleeding through the panel. overscroll-contain
             * stops a wheel past the end of the panel from scrolling the page
             * out from under it.
             *
             * scroll-pb-6 matches the bottom padding below, for what the
             * keyboard scrolls into view: the workflow picker's arrow keys, or
             * Tab through a form, stop the same 24px short of the footer
             * rather than leaving the item on its divider.
             */}
            <div
              ref={contentRef}
              className="min-h-0 flex-1 overflow-y-auto overscroll-contain scroll-pb-6"
              data-testid="side-over-content"
              // Popups that stay inside their surroundings stay in this body.
              data-anchored-popup-boundary="true"
            >
              {/*
               * The bottom padding is kept at every width. It used to go with
               * the top padding from sm up (sm:py-0), so on any screen 640px or
               * wider the last row of a scrolled panel - the workflow picker's
               * "Browse all resources" - sat flush on the footer's divider.
               * Only the top is still dropped from sm up: callers rely on it,
               * such as the workflow picker, whose sticky search box sits at
               * the very top and brings its own spacing.
               */}
              <div
                ref={contentInnerRef}
                className="space-y-6 px-5 py-6 sm:space-y-0 sm:divide-y sm:divide-gray-200 sm:pt-0"
              >
                {/*
                 * A panel is a surface of its own: a card drawn in it is
                 * never a section of the card it was opened from, nor is
                 * what it draws a value of the detail card it was opened
                 * from (DetailValueContext), nor a cell of the table it was
                 * opened from (TableCellContext), nor are its options that
                 * card's (CardMenuExtrasContext). It is a page of its own
                 * for the words it marks too: they are counted apart from
                 * the page's (GlossaryMarks).
                 */}
                <CardSurfaceContext.Provider value={CardSurface.Page}>
                  <CardMenuExtrasContext.Provider value={null}>
                    <DetailValueContext.Provider value={false}>
                      <TableCellContext.Provider value={false}>
                        <GlossaryMarksPage>{props.children}</GlossaryMarksPage>
                      </TableCellContext.Provider>
                    </DetailValueContext.Provider>
                  </CardMenuExtrasContext.Provider>
                </CardSurfaceContext.Provider>
              </div>
            </div>
            <div
              className={`relative z-10 flex flex-shrink-0 justify-between border-t border-gray-200 px-4 py-5 transition-shadow duration-200 sm:px-6 ${
                isContentHiddenBelow
                  ? "shadow-[0_-6px_10px_-10px_var(--ou-modal-scroll-shadow,rgb(15_23_42_/_0.35))]"
                  : ""
              }`}
              data-testid="side-over-footer"
            >
              <div className="flex justify-start space-x-3">
                {props.leftFooterElement}
              </div>
              <div className="flex justify-end space-x-3">
                <Button
                  title="Close"
                  disabled={props.closeButtonDisabled}
                  onClick={() => {
                    props.onClose();
                  }}
                  buttonStyle={ButtonStyleType.NORMAL}
                  /*
                   * Below md a button is as wide as it is given room for, so
                   * Close and the action shared the footer half and half -
                   * "Close" with room to spare beside an action whose words
                   * ("Create alert for this event") broke over two or three
                   * lines. Close keeps the width of its own word there, and
                   * the action takes the rest of the line.
                   */
                  className={SIDE_OVER_CLOSE_BUTTON_CLASS_NAME}
                />

                {props.onSubmit && (
                  <Button
                    title={props.submitButtonText || "Save"}
                    isTitleTranslated={
                      Boolean(props.submitButtonText) &&
                      props.isSubmitButtonTextTranslated
                    }
                    disabled={props.submitButtonDisabled}
                    isLoading={props.submitButtonIsLoading}
                    onClick={() => {
                      props.onSubmit!();
                    }}
                    buttonStyle={ButtonStyleType.PRIMARY}
                    shortcutHint={
                      showSubmitShortcutHint
                        ? getSubmitShortcutHint()
                        : undefined
                    }
                    isShortcutHintVisualOnly={showSubmitShortcutHint}
                    ariaKeyShortcuts={
                      showSubmitShortcutHint
                        ? getSubmitShortcutAriaKeyShortcuts()
                        : undefined
                    }
                  />
                )}
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );

  if (!portalTarget) {
    return sideOver;
  }

  return createPortal(sideOver, portalTarget);
};

export default SideOver;
