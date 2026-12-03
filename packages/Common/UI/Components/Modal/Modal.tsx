import { isEscapePassedOn } from "../Dropdown/DropdownEscape";
import { isDialogAside } from "./DialogAside";
import readAsWritten from "../IsolatedText/ReadAsWritten";
import useTranslator from "../../Utils/UseTranslator";
import { Translator } from "../../Utils/TranslateTemplate";
import { getDialogWhatFailed } from "../../Utils/DialogWhatFailed";
import { ButtonStyleType } from "../Button/Button";
import ButtonType from "../Button/ButtonTypes";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import Icon from "../Icon/Icon";
import Loader, { LoaderType } from "../Loader/Loader";
import ModalBody from "./ModalBody";
import { CardSurface, CardSurfaceContext } from "../Card/CardSurface";
import { CardMenuExtrasContext } from "../Card/CardMenuExtras";
import { DetailValueContext } from "../Detail/DetailValueContext";
import { TableCellContext } from "../Table/TableCellContext";
import { GlossaryMarksPage } from "../Glossary/GlossaryMarks";
import ModalFooter from "./ModalFooter";
import { LOADER_COLOR } from "../Loader/LoaderLayout";
import IconProp from "../../../Types/Icon/IconProp";
import useTranslateValue from "../../Utils/Translation";
import { wasPressConsumedByAnAnchoredPopup } from "../../Types/LayeredDismissal";
import { usePageScrollLock } from "../../Utils/PageScrollLock";
import {
  getSubmitShortcutAriaKeyShortcuts,
  getSubmitShortcutHint,
  isDestructiveButtonStyle,
  isSubmitShortcutEvent,
} from "../../Utils/SubmitShortcut";
import { UNSAVED_CHANGES_SCOPE_ATTRIBUTE } from "../../Utils/NewVersion/UnsavedChanges";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";

/*
 * Nesting depth of open modals in the React tree (0 for a top-level modal,
 * 1 for a modal rendered inside another modal, and so on).
 *
 * Because Modal portals to document.body (or document.fullscreenElement), two
 * nested modals that mount in the same commit are appended to the portal target
 * bottom-up (child before parent). Tracking depth in React context preserves
 * true visual stacking order (z-index 50 + depth, capped below
 * DROPDOWN_MENU_Z_INDEX) and guarantees `isTopmostDialog` always identifies the
 * innermost modal regardless of portal DOM insertion order.
 */
const ModalDepthContext: React.Context<number> = React.createContext<number>(0);

export enum ModalWidth {
  Normal,
  Medium,
  Large,
}

type PortalTargetFunction = () => HTMLElement | null;

/*
 * Where the modal is appended in the DOM, not where it appears on screen — it
 * is `position: fixed` either way.
 *
 * Portaling to `document.fullscreenElement || document.body` prevents any
 * ancestor stacking context (SideOver at z-30, transformed tabs, overflow
 * containers) from clipping or trapping the modal, and ensures modals opened
 * inside a fullscreen dashboard or chart still paint in the browser's top
 * layer (matching SideOver's contract).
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

/*
 * What a dialog counts as a form when a field draws late: a <form>, or the
 * root BasicForm marks as a form scope (it draws no <form> element). Every
 * create and edit dialog is a BasicForm.
 */
export const DIALOG_FORM_SELECTOR: string = `form, [${UNSAVED_CHANGES_SCOPE_ATTRIBUTE}="form"]`;

/*
 * The place a form's control draws while its file is on its way - the
 * record picker, a code editor, a file picker (LazyControlPlaceholder) -
 * which takes no focus itself.
 */
export const LOADING_CONTROL_SELECTOR: string = '[data-load-state="loading"]';

/*
 * Whether `element` is a control of a form in `body` with a field before it
 * still on its way (LOADING_CONTROL_SELECTOR). The form's first field is
 * then where it starts, once it arrives: Link Existing Monitors' picker
 * draws its place first, and the dialog started on the switch after it,
 * the only control there yet, so the picker never had the focus.
 */
export const isAfterALoadingField: (
  element: HTMLElement,
  body: HTMLElement | null,
) => boolean = (element: HTMLElement, body: HTMLElement | null): boolean => {
  const form: Element | null = element.closest(DIALOG_FORM_SELECTOR);

  if (!form || !body || !body.contains(form)) {
    return false;
  }

  return Array.from(form.querySelectorAll(LOADING_CONTROL_SELECTOR)).some(
    (loading: Element): boolean => {
      return Boolean(
        loading.compareDocumentPosition(element) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      );
    },
  );
};

/*
 * On a phone the dialog is a sheet from the screen's foot, as tall as what
 * it holds up to the screen's height. Content whose height changes as the
 * reader types - a picker whose search lists more than its picks did -
 * carries this attribute, and the sheet then takes its whole height from the
 * start, its body scrolling, so nothing the content draws moves the sheet
 * under the reader's finger. The panel's
 * max-sm:has-[[data-fills-phone-sheet]] class names it.
 */
export const PHONE_SHEET_FILLED_ATTRIBUTE: string = "data-fills-phone-sheet";

/*
 * A plain button the footer draws between Cancel and the submit button: a
 * way to move on that is not the dialog's action, such as Next on a stepped
 * edit form whose submit button saves from any step. Never primary - the
 * submit button is the dialog's one primary action.
 */
export interface ModalSecondaryButton {
  title: string;
  onClick: () => void;
  dataTestId?: string | undefined;
  disabled?: boolean | undefined;
}

export interface ComponentProps {
  // In English, looked up here - unless isTitleTranslated says otherwise.
  title: string;
  /*
   * The title is in the reader's words already: a sentence the page built
   * around a value ("SCIM URLs - {{name}}", "Restore the backup of
   * {{time}}"), or a front end's own keyed text. It is drawn as given:
   * looked up again, a translation that is itself an English key reads as
   * another word, as the Spanish "Red" (Network) read "Rojo" (#8224,
   * #8633). Left out, the title is English, looked up here.
   */
  isTitleTranslated?: boolean | undefined;
  /*
   * A line under the title. An element can carry a link - to the page where
   * what the dialog picks from is made (Add a Custom Role's Roles page) -
   * that never takes the dialog's first focus: nothing in the header does.
   */
  description?: string | ReactElement | undefined;
  children: Array<ReactElement> | ReactElement;
  onClose?: undefined | (() => void);
  submitButtonText?: undefined | string;
  onSubmit?: (() => void) | undefined;
  submitButtonStyleType?: undefined | ButtonStyleType;
  submitButtonType?: undefined | ButtonType;
  closeButtonStyleType?: undefined | ButtonStyleType;
  isLoading?: undefined | boolean;
  disableSubmitButton?: undefined | boolean;
  error?: string | undefined;
  /*
   * What the dialog was doing, in the reader's language - "Couldn't delete
   * the note." - said first when the error is one nobody explained
   * (ModalBody). Left out, the dialog names itself by its title: "“Rotate
   * Verification Code” did not finish." (DialogWhatFailed, #7680). A dialog
   * whose title names no action - "Error", "Test Failed" - says it here.
   */
  errorWhatFailed?: string | undefined;
  isBodyLoading?: boolean | undefined;
  modalWidth?: ModalWidth | undefined;
  rightElement?: ReactElement | undefined;
  closeButtonText?: string | undefined;
  leftFooterElement?: ReactElement | undefined;
  disableCloseOnBackdropClick?: boolean | undefined;
  secondaryButton?: ModalSecondaryButton | undefined;
  /*
   * Whether the dialog holds unsaved user edits. When true (and
   * confirmCloseWhenDirty is not false), an accidental backdrop click asks
   * for confirmation via a lightweight inline bar ("Discard unsaved changes?"
   * -> Keep Editing / Discard) instead of silently destroying user input.
   * Explicit Cancel, header X, and Escape close immediately, and untouched
   * (clean) dialogs close immediately on backdrop click too.
   */
  isDirty?: boolean | undefined;
  /*
   * Whether dirty dialogs show the inline discard confirmation before closing
   * on an accidental backdrop click. Defaults to true whenever isDirty is true.
   */
  confirmCloseWhenDirty?: boolean | undefined;
  /*
   * Starts the focus on the dialog itself, not on its button: for a dialog
   * whose one button stops something already running - a bulk action's
   * Stop - so that a stray Enter (the one that confirmed the action, held a
   * moment too long) never presses it. Tab still reaches the button. And
   * it stays there when a form draws in the dialog late: a widget's
   * settings open on their Live Preview, above the fields (#7174).
   */
  isInitialFocusOnDialog?: boolean | undefined;
  /*
   * Starts the focus on the close button (Cancel, Keep Editing), as a
   * destructive confirmation does, though the submit button is not
   * destructive: for a question whose primary answer does something others
   * see or are paged by - the leave question's Save Changes saves a board
   * the project opens, or the layers that decide who is on call - and whose
   * close changes nothing. A stray Enter keeps the person where they were.
   */
  isInitialFocusOnCloseButton?: boolean | undefined;
  /*
   * The way out waits while what the dialog started runs: the close button
   * is locked (faded, the not-allowed cursor), the header's X too, and
   * Escape and a press outside do nothing. For an action that takes a step
   * once it lands - Save Changes in the leave question saves, then leaves -
   * so closing the dialog half way could not leave the person where they
   * asked to stay.
   */
  isCloseDisabled?: boolean | undefined;
  /*
   * The id of what the dialog says, when its words are in its body rather
   * than under its title - a ConfirmModal's one sentence: a screen reader
   * reads it out with the dialog's name ("Leave without saving?, You have
   * unsaved changes ..."), not only the name and the focused button. A
   * description under the title is read out instead.
   */
  describedById?: string | undefined;
  /*
   * Optional wrapper attributes rendered inside the modal's portal around
   * `modal-portal-root` so callers that identify or align a portaled dialog
   * container (such as RowActionDialogs) keep that wrapper around the modal
   * instead of leaving an empty outer portal div in document.body.
   */
  portalWrapperTestId?: string | undefined;
  portalWrapperClassName?: string | undefined;
}

/*
 * A field drawn to be read, not changed: a read-only text field, or one
 * marked aria-readonly. It can take the focus - to be read out, or copied -
 * but a dialog does not start there: a caret and a focus ring on a field
 * that takes nothing say "type here" to someone who cannot.
 */
export const isReadOnlyField: (element: HTMLElement) => boolean = (
  element: HTMLElement,
): boolean => {
  if (
    (element instanceof HTMLInputElement ||
      element instanceof HTMLTextAreaElement) &&
    element.readOnly
  ) {
    return true;
  }

  return element.getAttribute("aria-readonly") === "true";
};

/*
 * The first of `elements` that can be changed, else the first of them: a
 * read-only field only when there is nothing else.
 */
const findFirstChangeable: (
  elements: Array<HTMLElement>,
) => HTMLElement | undefined = (
  elements: Array<HTMLElement>,
): HTMLElement | undefined => {
  return (
    elements.find((element: HTMLElement): boolean => {
      return !isReadOnlyField(element);
    }) || elements[0]
  );
};

/*
 * A link: pressed, it leaves the dialog - and, but for one opened in a new
 * tab, the page with what the dialog was about.
 */
export const isLinkThatLeaves: (element: HTMLElement) => boolean = (
  element: HTMLElement,
): boolean => {
  return (
    (element instanceof HTMLAnchorElement && element.hasAttribute("href")) ||
    element.getAttribute("role") === "link"
  );
};

/*
 * What a dialog never starts on: a link, which leads away, and a control
 * that only explains another (DialogAside) - a field's help (i), a defined
 * word in a field's title - which stood a Tab before the field.
 */
const isPassedOverAtFirst: (element: HTMLElement) => boolean = (
  element: HTMLElement,
): boolean => {
  return isLinkThatLeaves(element) || isDialogAside(element);
};

/*
 * Where focus starts when a dialog opens (WAI-ARIA's dialog pattern: on its
 * first field for a form, else on the control the dialog is for).
 *
 * A control in the body comes first, so a form can be typed into straight
 * away, and a dialog whose body is what it is opened for starts there: a
 * webhook trigger's Copy URL, "Start from scratch" in Create Dashboard, the
 * first of a picker's choices. A link in the body never does: it leads away
 * from the dialog, and Enter on it left the page. The Kubernetes AI agent's
 * "Turn on automatic investigation?" opened on its "Incident AI settings"
 * link, so Enter went to the settings instead of turning it on (#7360). A
 * link is passed over for the next control in the body, a field after it, or
 * else the footer.
 *
 * A dialog with nothing in its body but words and links - a confirmation, a
 * notice - starts on the button the dialog is for: the affirmative action,
 * so Enter does what the one highlighted button says. Starting on Cancel,
 * the first button in the footer, put the focus ring round Cancel and made
 * it look like the main action. A destructive confirmation (a DANGER submit)
 * is the exception and starts on Cancel, the least destructive choice, as
 * WAI-ARIA advises for a confirmation of what cannot be undone: a stray
 * Enter never deletes anything. So does a dialog that asks for its close
 * button (isCloseButtonPreferred). A dialog with no submit button and only
 * links in its body - a list of pages to open - starts on its first link,
 * what it is opened for.
 *
 * The header's X is never the starting point, and nor is anything else in
 * the header: a control there (rightElement) is an aside - a way to the
 * help, say - and starting on it would take the focus away from the field
 * the dialog is for. Nor is a control that only explains another - a
 * field's help (i), a defined word in its title (DialogAside): the field it
 * explains comes first. Nor is a field shown only to be read - an edit dialog's
 * start time once it has started, drawn read-only so it can still be read
 * (isReadOnlyField): the first field that can be changed comes before it,
 * and Tab still reaches it.
 */
export const pickInitialFocusElement: (data: {
  focusableElements: Array<HTMLElement>;
  footer: HTMLElement | null;
  isSubmitDestructive: boolean;
  header?: HTMLElement | null | undefined;
  // The dialog asks to start on Cancel (isInitialFocusOnCloseButton).
  isCloseButtonPreferred?: boolean | undefined;
}) => HTMLElement | undefined = (data: {
  focusableElements: Array<HTMLElement>;
  footer: HTMLElement | null;
  isSubmitDestructive: boolean;
  header?: HTMLElement | null | undefined;
  isCloseButtonPreferred?: boolean | undefined;
}): HTMLElement | undefined => {
  const header: HTMLElement | null | undefined = data.header;
  const candidates: Array<HTMLElement> = data.focusableElements.filter(
    (element: HTMLElement) => {
      return (
        element.getAttribute("data-testid") !== "close-button" &&
        !(header && header.contains(element))
      );
    },
  );

  const footer: HTMLElement | null = data.footer;

  const inTheBody: Array<HTMLElement> = candidates.filter(
    (element: HTMLElement) => {
      return !footer || !footer.contains(element);
    },
  );

  /*
   * The body's first control that is no link and explains nothing, one
   * that can be changed first.
   */
  const firstInTheBody: HTMLElement | undefined = findFirstChangeable(
    inTheBody.filter((element: HTMLElement): boolean => {
      return !isPassedOverAtFirst(element);
    }),
  );

  if (firstInTheBody) {
    return firstInTheBody;
  }

  const findFooterButton: (testId: string) => HTMLElement | undefined = (
    testId: string,
  ): HTMLElement | undefined => {
    return candidates.find((element: HTMLElement) => {
      return (
        Boolean(footer && footer.contains(element)) &&
        element.getAttribute("data-testid") === testId
      );
    });
  };

  const submitButton: HTMLElement | undefined = findFooterButton(
    "modal-footer-submit-button",
  );
  const cancelButton: HTMLElement | undefined = findFooterButton(
    "modal-footer-close-button",
  );

  // A confirmation or a notice: the button it is for.
  if (submitButton) {
    return data.isSubmitDestructive || data.isCloseButtonPreferred
      ? cancelButton || submitButton
      : submitButton;
  }

  // No submit: the links are what the dialog is for, else its way out.
  return inTheBody[0] || cancelButton || candidates[0];
};

const Modal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString, translateValue } = useTranslateValue();
  const translator: Translator = useTranslator();
  // Looked up once: English here, a title in the reader's words as given.
  const translatedTitle: string = props.isTitleTranslated
    ? props.title
    : translateString(props.title) || props.title;
  const translatedDescription: string | ReactElement | undefined =
    translateValue(props.description);
  const translatedSubmitButtonText: string | undefined = translateString(
    props.submitButtonText,
  );
  const translatedCloseButtonText: string | undefined = translateString(
    props.closeButtonText,
  );
  const translatedCloseLabel: string = translateString("Close") || "Close";
  const modalDepth: number = useContext(ModalDepthContext);
  const modalRef: React.RefObject<HTMLDivElement> =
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
  const onCloseRef: React.MutableRefObject<(() => void) | undefined> = useRef<
    (() => void) | undefined
  >(props.onClose);
  const onSubmitRef: React.MutableRefObject<(() => void) | undefined> = useRef<
    (() => void) | undefined
  >(props.onSubmit);
  onSubmitRef.current = props.onSubmit;
  const secondaryButtonRef: React.MutableRefObject<
    ModalSecondaryButton | undefined
  > = useRef<ModalSecondaryButton | undefined>(props.secondaryButton);
  secondaryButtonRef.current = props.secondaryButton;
  const isLoadingRef: React.MutableRefObject<boolean> = useRef<boolean>(
    Boolean(props.isLoading),
  );
  isLoadingRef.current = Boolean(props.isLoading);
  const isBodyLoadingRef: React.MutableRefObject<boolean> = useRef<boolean>(
    Boolean(props.isBodyLoading),
  );
  isBodyLoadingRef.current = Boolean(props.isBodyLoading);
  const disableSubmitButtonRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(props.disableSubmitButton));
  disableSubmitButtonRef.current = Boolean(props.disableSubmitButton);
  const submitButtonStyleType: ButtonStyleType =
    props.submitButtonStyleType ?? ButtonStyleType.PRIMARY;
  const isSubmitDestructive: boolean = isDestructiveButtonStyle(
    submitButtonStyleType,
  );
  const isSubmitDestructiveRef: React.MutableRefObject<boolean> =
    useRef<boolean>(isSubmitDestructive);
  isSubmitDestructiveRef.current = isSubmitDestructive;
  const isInitialFocusOnDialogRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(props.isInitialFocusOnDialog));
  isInitialFocusOnDialogRef.current = Boolean(props.isInitialFocusOnDialog);
  const isInitialFocusOnCloseButtonRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(props.isInitialFocusOnCloseButton));
  isInitialFocusOnCloseButtonRef.current = Boolean(
    props.isInitialFocusOnCloseButton,
  );
  // Whether the way out waits, as the Escape handler reads it (isCloseDisabled).
  const isCloseDisabledRef: React.MutableRefObject<boolean> = useRef<boolean>(
    Boolean(props.isCloseDisabled),
  );
  isCloseDisabledRef.current = Boolean(props.isCloseDisabled);
  const shouldConfirmClose: boolean =
    Boolean(props.isDirty) && props.confirmCloseWhenDirty !== false;
  const [showDiscardConfirm, setShowDiscardConfirm] = useState<boolean>(false);
  const shouldConfirmCloseRef: React.MutableRefObject<boolean> =
    useRef<boolean>(shouldConfirmClose);
  shouldConfirmCloseRef.current = shouldConfirmClose;
  const showDiscardConfirmRef: React.MutableRefObject<boolean> =
    useRef<boolean>(showDiscardConfirm);
  showDiscardConfirmRef.current = showDiscardConfirm;

  useEffect(() => {
    if (!shouldConfirmClose && showDiscardConfirm) {
      setShowDiscardConfirm(false);
    }
  }, [shouldConfirmClose, showDiscardConfirm]);

  const handleBackdropDismissRequest: () => void = useCallback((): void => {
    if (!onCloseRef.current || isCloseDisabledRef.current) {
      return;
    }

    if (shouldConfirmCloseRef.current) {
      setShowDiscardConfirm(true);
      return;
    }

    onCloseRef.current();
  }, []);

  const handleExplicitClose: () => void = useCallback((): void => {
    if (!onCloseRef.current || isCloseDisabledRef.current) {
      return;
    }

    setShowDiscardConfirm(false);
    onCloseRef.current();
  }, []);

  const handleKeepEditing: () => void = useCallback((): void => {
    setShowDiscardConfirm(false);
  }, []);

  const handleConfirmDiscard: () => void = useCallback((): void => {
    setShowDiscardConfirm(false);
    onCloseRef.current?.();
  }, []);
  const backdropPressStartedOutsideRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const backdropPressEndedInsideRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const titleId: string = useId();
  const descriptionId: string = useId();

  /*
   * The modal is mounted in its closed state and flipped open one frame later
   * so the browser has something to transition from. Without that first paint
   * the panel would simply appear.
   */
  const [hasEntered, setHasEntered] = useState<boolean>(false);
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

  /*
   * A body taller than the modal hides content above and below the fold. The
   * header and footer grow a shadow in whichever direction that is true, which
   * is the only cue that the body scrolls at all.
   */
  const [isContentHiddenAbove, setIsContentHiddenAbove] =
    useState<boolean>(false);
  const [isContentHiddenBelow, setIsContentHiddenBelow] =
    useState<boolean>(false);

  useEffect(() => {
    onCloseRef.current = props.onClose;
  }, [props.onClose]);

  useEffect(() => {
    const open: () => void = (): void => {
      setHasEntered(true);
    };

    const frame: number = requestAnimationFrame(open);

    /*
     * A hidden or throttled tab never runs an animation frame, and a modal that
     * opened there would sit at zero opacity. The timer is the safety net: it
     * skips the transition rather than the modal.
     */
    const fallbackTimer: ReturnType<typeof setTimeout> = setTimeout(open, 80);

    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(fallbackTimer);
    };
  }, []);

  usePageScrollLock(true);

  useEffect(() => {
    const content: HTMLDivElement | null = contentRef.current;

    if (!content) {
      return undefined;
    }

    const measure: () => void = (): void => {
      /*
       * A pixel of tolerance: fractional layout heights otherwise leave the
       * bottom shadow up forever on a body that is already fully scrolled.
       */
      setIsContentHiddenAbove(content.scrollTop > 1);
      setIsContentHiddenBelow(
        content.scrollHeight - content.scrollTop - content.clientHeight > 1,
      );
    };

    measure();
    content.addEventListener("scroll", measure, { passive: true });

    /*
     * ResizeObserver is missing in jsdom and in older browsers. Falling back to
     * resize events keeps the shadows roughly right there; what it cannot catch
     * is the body growing on its own, which only matters once the modal is up.
     */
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
   * Why the last action failed - a refusal the server sent back - is drawn
   * at the top of the body (ModalBody). A body scrolled down, as a long form
   * is on a phone or with its fold open, left it out of sight: the button
   * was pressed, its spinner stopped, and nothing seemed to happen. A new
   * reason brings the top of the body back into view. The same reason kept,
   * or none, leaves the scroll where the person put it.
   */
  useEffect(() => {
    const content: HTMLDivElement | null = contentRef.current;

    if (!props.error || !content || content.scrollTop <= 0) {
      return;
    }

    const prefersReducedMotion: boolean =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;

    if (typeof content.scrollTo === "function") {
      content.scrollTo({
        top: 0,
        behavior: prefersReducedMotion ? "auto" : "smooth",
      });
      return;
    }

    content.scrollTop = 0;
  }, [props.error]);

  const isTopmostDialog: () => boolean = useCallback((): boolean => {
    const modal: HTMLDivElement | null = modalRef.current;

    if (!modal) {
      return false;
    }

    const openDialogs: Array<Element> = Array.from(
      document.querySelectorAll('[role="dialog"][aria-modal="true"]'),
    );

    if (openDialogs.length === 0) {
      return false;
    }

    let highestDepth: number = -1;
    let topmostDialog: Element | null = null;

    for (const dialog of openDialogs) {
      const depth: number = Number(
        dialog.getAttribute("data-modal-depth") || "0",
      );

      if (depth >= highestDepth) {
        highestDepth = depth;
        topmostDialog = dialog;
      }
    }

    return topmostDialog === modal;
  }, []);

  useEffect(() => {
    const modal: HTMLDivElement | null = modalRef.current;
    if (!modal) {
      return undefined;
    }

    const getFocusableElements: () => Array<HTMLElement> =
      (): Array<HTMLElement> => {
        return Array.from(
          modal.querySelectorAll<HTMLElement>(
            'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
          ),
        ).filter((element: HTMLElement) => {
          /*
           * Collapsed sections and closed dropdowns leave focusable elements in
           * the DOM with no box at all, and tabbing onto one of those looks
           * exactly like focus escaping the modal. checkVisibility does not
           * exist in jsdom, where nothing has a box to begin with, so the
           * fallback keeps every element in the cycle there.
           */
          const isRendered: boolean =
            typeof element.checkVisibility !== "function" ||
            element.checkVisibility();

          /*
           * A control in a disabled fieldset carries no disabled attribute
           * of its own, but it is disabled all the same: the browser neither
           * focuses it nor tabs to it. A workflow step's settings on a view
           * are held still that way (WorkflowViewOnlyFieldset), and a
           * dropdown there - a react-select input, tabindex 0 - was picked
           * as the field to start on: its focus() did nothing, and the focus
           * stayed outside the dialog.
           */
          return (
            !element.hasAttribute("disabled") &&
            !element.matches(":disabled") &&
            element.getAttribute("aria-hidden") !== "true" &&
            isRendered
          );
        });
      };

    /*
     * The footer is a direct child of the panel. Searching the whole panel
     * would find a nested dialog's footer first, since a dialog opened from
     * inside this one renders in its body.
     */
    const footer: HTMLElement | null =
      (Array.from(modal.children).find((child: Element) => {
        return child.getAttribute("data-testid") === "modal-footer";
      }) as HTMLElement | undefined) || null;

    // Found the same way, for the same reason.
    const header: HTMLElement | null =
      (Array.from(modal.children).find((child: Element) => {
        return child.getAttribute("data-testid") === "modal-header";
      }) as HTMLElement | undefined) || null;

    /*
     * A control of a form whose first field is still on its way is no place
     * to start (isAfterALoadingField): the dialog starts as it does for a
     * form that draws late, and the field takes the focus once it arrives.
     */
    const initialFocusElement: HTMLElement | undefined =
      isInitialFocusOnDialogRef.current
        ? undefined
        : pickInitialFocusElement({
            focusableElements: getFocusableElements().filter(
              (element: HTMLElement): boolean => {
                return !isAfterALoadingField(element, contentRef.current);
              },
            ),
            footer,
            isSubmitDestructive: isSubmitDestructiveRef.current,
            header,
            isCloseButtonPreferred: isInitialFocusOnCloseButtonRef.current,
          });

    const placedFocusElement: HTMLElement = initialFocusElement || modal;

    if (isTopmostDialog()) {
      /*
       * Without scrolling the page behind the dialog. The Dashboard draws its
       * Tailwind as classes first appear, so the first dialog a page opens
       * can be focused before its overlay is styled as fixed: for that
       * moment the panel sits at the foot of the page, and a plain focus()
       * scrolled the whole page down to it - the Rule Library's Add 17
       * Recommended Rules left the reader 4,500px down the list, behind the
       * dialog, and still there once it closed. Styled, the overlay is the
       * window's size: there is nothing to scroll to.
       */
      placedFocusElement.focus({ preventScroll: true });
    }

    /*
     * A form that draws after the dialog opens - one that reads its record,
     * or the options of a field, first - had no field yet when the focus was
     * placed, so it went to the footer's button (Add a Role's Add Role) and
     * stayed there once the fields came. A text field focuses itself as it
     * draws (FormField's autoFocus), but a form that starts on a pick - a
     * role picker, a dropdown, a switch, cards to choose from - did not.
     * Until a field arrives, the dialog watches its body; the first control
     * of a form drawn there (DIALOG_FORM_SELECTOR) takes the focus, as it
     * would have had the form drawn at once. Only while the
     * focus is still where the dialog put it: a person who has tabbed,
     * clicked or typed keeps their place. Content that is not a form - the
     * list an Archive dialog fills in, a link in a notice - never takes it.
     */
    const content: HTMLDivElement | null = contentRef.current;
    let lateFieldWatcher: MutationObserver | null = null;

    const stopWatchingForALateField: () => void = (): void => {
      lateFieldWatcher?.disconnect();
      lateFieldWatcher = null;
    };

    const isFocusPlacedInBody: boolean = Boolean(
      initialFocusElement && content && content.contains(initialFocusElement),
    );

    /*
     * A dialog asked to start on itself keeps the focus there: a form that
     * draws late does not take it (isInitialFocusOnDialog).
     */
    if (
      content &&
      !isFocusPlacedInBody &&
      !isInitialFocusOnDialogRef.current &&
      typeof MutationObserver !== "undefined"
    ) {
      lateFieldWatcher = new MutationObserver((): void => {
        const activeElement: Element | null = document.activeElement;

        if (
          activeElement !== placedFocusElement &&
          activeElement !== document.body &&
          activeElement !== null
        ) {
          stopWatchingForALateField();
          return;
        }

        if (!isTopmostDialog()) {
          return;
        }

        /*
         * The first control of a form in the body that can be changed - a
         * read-only one only when there is nothing else - as where a dialog
         * drawn at once starts (pickInitialFocusElement). None after a field
         * still on its way: that field is the form's first, and the watch
         * goes on until it arrives.
         */
        const lateField: HTMLElement | undefined = findFirstChangeable(
          getFocusableElements().filter((element: HTMLElement): boolean => {
            const form: Element | null = element.closest(DIALOG_FORM_SELECTOR);

            return (
              Boolean(form && content.contains(form)) &&
              !isAfterALoadingField(element, content)
            );
          }),
        );

        if (!lateField) {
          return;
        }

        stopWatchingForALateField();
        lateField.focus({ preventScroll: true });
      });

      lateFieldWatcher.observe(content, { childList: true, subtree: true });
    }

    const handleKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      /*
       * A key something inside handled is its own - but not an Escape a
       * closed Dropdown passed on, which react-select marks as handled.
       */
      if (
        (event.defaultPrevented && !isEscapePassedOn(event)) ||
        !isTopmostDialog()
      ) {
        return;
      }

      if (event.key === "Escape" && onCloseRef.current) {
        event.preventDefault();

        // What the dialog started is still running: it stays (isCloseDisabled).
        if (isCloseDisabledRef.current) {
          return;
        }

        // Pressing Escape while the discard confirmation is open returns to editing.
        if (showDiscardConfirmRef.current) {
          setShowDiscardConfirm(false);
          return;
        }

        onCloseRef.current();

        return;
      }

      /*
       * Cmd+Enter (macOS) / Ctrl+Enter (Win/Linux) submits the topmost
       * non-destructive modal, or advances Next on a non-final stepped wizard
       * step. Never fires on destructive confirmations, close-button-first or
       * dialog-first confirmations, loading/disabled states, discard prompts,
       * IME compositions, or already-handled events.
       */
      if (isSubmitShortcutEvent(event)) {
        const isBlockedBySafetyGuard: boolean =
          isSubmitDestructiveRef.current ||
          isInitialFocusOnCloseButtonRef.current ||
          isInitialFocusOnDialogRef.current ||
          isLoadingRef.current ||
          isBodyLoadingRef.current ||
          showDiscardConfirmRef.current;

        if (isBlockedBySafetyGuard) {
          return;
        }

        if (onSubmitRef.current && !disableSubmitButtonRef.current) {
          event.preventDefault();
          onSubmitRef.current();
          return;
        }

        if (
          !onSubmitRef.current &&
          secondaryButtonRef.current &&
          !secondaryButtonRef.current.disabled
        ) {
          event.preventDefault();
          secondaryButtonRef.current.onClick();
          return;
        }

        return;
      }

      if (event.key !== "Tab") {
        return;
      }

      const focusableElements: Array<HTMLElement> = getFocusableElements();

      if (focusableElements.length === 0) {
        event.preventDefault();
        modal.focus();
        return;
      }

      const firstFocusableElement: HTMLElement = focusableElements[0]!;
      const lastFocusableElement: HTMLElement =
        focusableElements[focusableElements.length - 1]!;
      const activeElement: Element | null = document.activeElement;

      if (
        event.shiftKey &&
        (activeElement === firstFocusableElement ||
          !modal.contains(activeElement))
      ) {
        event.preventDefault();
        lastFocusableElement.focus();
      } else if (
        !event.shiftKey &&
        (activeElement === lastFocusableElement ||
          !modal.contains(activeElement))
      ) {
        event.preventDefault();
        firstFocusableElement.focus();
      }
    };

    document.addEventListener("keydown", handleKeyDown);

    return () => {
      stopWatchingForALateField();
      document.removeEventListener("keydown", handleKeyDown);

      if (previouslyFocusedElementRef.current?.isConnected) {
        previouslyFocusedElementRef.current.focus();
      }
    };
  }, [isTopmostDialog]);

  type BackdropPressHandler = (event: React.MouseEvent<HTMLDivElement>) => void;
  type IsEventOutsideModalFunction = (
    event: React.MouseEvent<HTMLDivElement>,
  ) => boolean;

  const isEventOutsideModal: IsEventOutsideModalFunction = (
    event: React.MouseEvent<HTMLDivElement>,
  ): boolean => {
    const modal: HTMLDivElement | null = modalRef.current;

    if (modal === null) {
      return false;
    }

    const target: Node = event.target as Node;

    /*
     * Dropdown menus inside the body (AutocompleteTextInput, OperatorSelector,
     * ColorPicker, IconPicker, react-select) portal themselves to document.body
     * so a scroll container cannot clip them. React dispatches events through
     * the *React* tree rather than the DOM tree, so picking one of those
     * options still bubbles into this handler even though the pointer never
     * touched the backdrop — and because the option is not a DOM descendant of
     * the panel, the containment check below read it as a click outside and
     * dismissed the dialog, discarding whatever the user had filled in.
     *
     * A press only counts as a backdrop press when it physically landed inside
     * the backdrop element this handler is attached to. That is a DOM question,
     * and `contains` is true of the element itself, so a press directly on this
     * layer or on the flex box it centres the panel in still dismisses.
     */
    if (!event.currentTarget.contains(target)) {
      return false;
    }

    return !modal.contains(target);
  };

  const onBackdropMouseDown: BackdropPressHandler = (
    event: React.MouseEvent<HTMLDivElement>,
  ): void => {
    backdropPressEndedInsideRef.current = false;

    /*
     * A press that a portalled popup has already spent on closing itself is
     * not a dismissal of this dialog. Without this, clicking the backdrop to
     * put away an open colour picker closed the picker and the form behind it
     * in one go.
     */
    if (wasPressConsumedByAnAnchoredPopup(event.nativeEvent)) {
      backdropPressStartedOutsideRef.current = false;
      return;
    }

    backdropPressStartedOutsideRef.current = isEventOutsideModal(event);
  };

  const onBackdropMouseUp: BackdropPressHandler = (
    event: React.MouseEvent<HTMLDivElement>,
  ): void => {
    /*
     * The click that follows is reported against the nearest common ancestor
     * of press and release — this very layer — so by the time it arrives the
     * two ends are indistinguishable. Where the release landed has to be
     * recorded while it is still known.
     */
    backdropPressEndedInsideRef.current = !isEventOutsideModal(event);
  };

  const onBackdropClick: BackdropPressHandler = (
    event: React.MouseEvent<HTMLDivElement>,
  ): void => {
    /*
     * Both ends of the click have to land on the backdrop. A press that
     * wandered across the edge of the panel in either direction is a drag —
     * selecting text in the body and releasing outside, or pressing outside and
     * releasing on the panel — and either used to be the fastest way to lose a
     * filled-in form.
     */
    const pressStartedOutside: boolean = backdropPressStartedOutsideRef.current;
    const pressEndedInside: boolean = backdropPressEndedInsideRef.current;
    backdropPressStartedOutsideRef.current = false;
    backdropPressEndedInsideRef.current = false;

    if (
      props.disableCloseOnBackdropClick ||
      props.isCloseDisabled ||
      !props.onClose ||
      !pressStartedOutside ||
      pressEndedInside ||
      !isEventOutsideModal(event) ||
      !isTopmostDialog()
    ) {
      return;
    }

    handleBackdropDismissRequest();
  };

  let modalWidthClassName: string = "sm:max-w-lg md:max-w-lg";

  if (props.modalWidth === ModalWidth.Medium) {
    modalWidthClassName = "sm:max-w-3xl md:max-w-3xl";
  } else if (props.modalWidth === ModalWidth.Large) {
    modalWidthClassName = "sm:max-w-7xl md:max-w-7xl";
  }

  /*
   * Once the panel has settled it carries no transform at all. A lingering
   * `scale-100` would make it the containing block for `position: fixed`, and
   * a modal opened from inside this one would be laid out against the panel
   * instead of the viewport.
   */
  const panelTransitionClassName: string = hasEntered
    ? "opacity-100"
    : "translate-y-6 opacity-0 sm:translate-y-0 sm:scale-95";

  const showSubmitShortcutHint: boolean = Boolean(
    props.onSubmit &&
      submitButtonStyleType === ButtonStyleType.PRIMARY &&
      !isSubmitDestructive &&
      !props.isInitialFocusOnCloseButton &&
      !props.isInitialFocusOnDialog &&
      !props.isLoading &&
      !props.isBodyLoading &&
      !props.disableSubmitButton &&
      !showDiscardConfirm,
  );

  /*
   * Keep nested modals above their parent (50..59) while staying beneath
   * DROPDOWN_MENU_Z_INDEX (60) so portalled menus and tooltips always paint
   * over modals at any depth.
   */
  const nestedZIndexStyle: React.CSSProperties | undefined =
    modalDepth > 0 ? { zIndex: 50 + Math.min(modalDepth, 9) } : undefined;

  const modalElement: ReactElement = (
    <ModalDepthContext.Provider value={modalDepth + 1}>
      <div
        className="relative z-50"
        data-testid="modal-portal-root"
        style={nestedZIndexStyle}
      >
        <div
          className={`fixed inset-0 bg-gray-950/45 backdrop-blur-[2px] transition-opacity duration-150 ease-out motion-reduce:transition-none ${
            hasEntered ? "opacity-100" : "opacity-0"
          }`}
          data-testid="modal-backdrop"
          aria-hidden="true"
        />

        <div
          className="fixed inset-0 z-50 overflow-y-auto"
          style={nestedZIndexStyle}
          onMouseDown={onBackdropMouseDown}
          onMouseUp={onBackdropMouseUp}
          onClick={onBackdropClick}
        >
          <div className="flex min-h-full items-end justify-center p-0 text-center sm:items-center sm:p-6">
            <div
              ref={modalRef}
              className={`relative flex max-h-[calc(100dvh-1rem)] w-full flex-col rounded-t-2xl border border-gray-200/80 bg-white text-start shadow-2xl ring-1 ring-black/5 transition duration-150 ease-out focus:outline-none motion-reduce:transition-none max-sm:has-[[data-fills-phone-sheet]]:h-[calc(100dvh-1rem)] sm:my-8 sm:max-h-[calc(100dvh-4rem)] sm:rounded-xl ${modalWidthClassName} ${panelTransitionClassName}`}
              data-testid="modal"
              data-modal-depth={modalDepth}
              aria-labelledby={titleId}
              aria-describedby={
                translatedDescription ? descriptionId : props.describedById
              }
              role="dialog"
              aria-modal="true"
              tabIndex={-1}
            >
              <div
                data-testid="modal-header"
                className={`relative z-10 flex shrink-0 items-start gap-3 rounded-t-2xl border-b border-gray-100 bg-white px-5 py-4 transition-shadow duration-200 sm:gap-4 sm:rounded-t-xl sm:px-6 ${
                  isContentHiddenAbove
                    ? "shadow-[0_6px_10px_-10px_var(--ou-modal-scroll-shadow,rgb(15_23_42_/_0.35))]"
                    : ""
                }`}
              >
                <div className="min-w-0 flex-1">
                  {/*
                   * A name in the title or the description - a variable, a
                   * host, a URL - may be one long word: it breaks rather than
                   * running under the close button.
                   */}
                  <h3
                    data-testid="modal-title"
                    className="text-base font-semibold leading-6 tracking-tight text-gray-900 [overflow-wrap:anywhere]"
                    id={titleId}
                  >
                    {translatedTitle}
                  </h3>
                  {/*
                   * text-pretty: a description that runs onto a second line
                   * takes a few words with it, never leaves one alone there
                   * ("... status pages and / team.").
                   */}
                  {translatedDescription && (
                    <p
                      id={descriptionId}
                      data-testid="modal-description"
                      className="mt-0.5 text-pretty text-sm leading-5 text-gray-500 [overflow-wrap:anywhere]"
                    >
                      {readAsWritten(
                        translatedDescription,
                        translator.language,
                      )}
                    </p>
                  )}
                </div>
                {props.rightElement && (
                  <div
                    data-testid="right-element"
                    className="flex shrink-0 items-center"
                  >
                    {props.rightElement}
                  </div>
                )}
                {props.onClose && (
                  <button
                    type="button"
                    title={translatedCloseLabel}
                    aria-label={translatedCloseLabel}
                    data-testid="close-button"
                    onClick={handleExplicitClose}
                    // Locked while what the dialog started runs (isCloseDisabled).
                    disabled={Boolean(props.isCloseDisabled)}
                    className={`-mr-1.5 -mt-0.5 inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-gray-400 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11 ${getHandDrawnButtonStateClassName(
                      {
                        isLocked: Boolean(props.isCloseDisabled),
                        hoverClassName: "hover:bg-gray-100 hover:text-gray-700",
                      },
                    )}`}
                  >
                    <Icon icon={IconProp.Close} className="h-4 w-4" />
                  </button>
                )}
              </div>

              <div
                ref={contentRef}
                className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-5 py-5 sm:px-6"
                data-testid="modal-content"
                /*
                 * A popup that stays inside its surroundings (the color field's)
                 * is kept inside this body: over the fields, never over the
                 * header or the footer's buttons (UseAnchoredFieldPopup).
                 */
                data-anchored-popup-boundary="true"
              >
                <div ref={contentInnerRef}>
                  <ModalBody
                    error={props.error}
                    whatFailed={
                      props.errorWhatFailed ||
                      getDialogWhatFailed(translator, translatedTitle)
                    }
                  >
                    {!props.isBodyLoading ? (
                      /*
                       * A dialog is a surface of its own: a card drawn in it is
                       * never a section of the card it was opened from, nor is
                       * what it draws a value of the detail card it was opened
                       * from (DetailValueContext), nor a cell of the table it
                       * was opened from (TableCellContext), nor are its
                       * options that card's (CardMenuExtrasContext). It is a
                       * page of its own for the words it marks too: they are
                       * counted apart from the page's (GlossaryMarks).
                       */
                      <CardSurfaceContext.Provider value={CardSurface.Page}>
                        <CardMenuExtrasContext.Provider value={null}>
                          <DetailValueContext.Provider value={false}>
                            <TableCellContext.Provider value={false}>
                              <GlossaryMarksPage>
                                {props.children}
                              </GlossaryMarksPage>
                            </TableCellContext.Provider>
                          </DetailValueContext.Provider>
                        </CardMenuExtrasContext.Provider>
                      </CardSurfaceContext.Provider>
                    ) : (
                      <div className="modal-body flex justify-center py-16">
                        <Loader
                          loaderType={LoaderType.Bar}
                          color={LOADER_COLOR}
                          size={200}
                        />
                      </div>
                    )}
                  </ModalBody>
                </div>
              </div>
              <ModalFooter
                submitButtonType={
                  props.submitButtonType
                    ? props.submitButtonType
                    : ButtonType.Button
                }
                /*
                 * `??`, not a truthiness test: ButtonStyleType.PRIMARY is 0, so
                 * `style ? style : default` threw an explicit PRIMARY away.
                 */
                submitButtonStyleType={submitButtonStyleType}
                closeButtonStyleType={
                  props.closeButtonStyleType ?? ButtonStyleType.NORMAL
                }
                submitButtonText={
                  translatedSubmitButtonText
                    ? translatedSubmitButtonText
                    : translateString("Save") || "Save"
                }
                submitShortcutHint={
                  showSubmitShortcutHint ? getSubmitShortcutHint() : undefined
                }
                submitAriaKeyShortcuts={
                  showSubmitShortcutHint
                    ? getSubmitShortcutAriaKeyShortcuts()
                    : undefined
                }
                closeButtonText={
                  translatedCloseButtonText
                    ? translatedCloseButtonText
                    : translateString("Cancel") || "Cancel"
                }
                onSubmit={props.onSubmit}
                onClose={props.onClose ? handleExplicitClose : undefined}
                isCloseDisabled={props.isCloseDisabled}
                isLoading={props.isLoading || false}
                disableSubmitButton={
                  props.isBodyLoading || props.disableSubmitButton
                }
                leftFooterElement={props.leftFooterElement}
                hasContentHiddenBelow={isContentHiddenBelow}
                showDiscardConfirm={showDiscardConfirm}
                onKeepEditing={handleKeepEditing}
                onConfirmDiscard={handleConfirmDiscard}
                discardConfirmMessage={
                  translateString("Discard unsaved changes?") ||
                  "Discard unsaved changes?"
                }
                keepEditingButtonText={
                  translateString("Keep Editing") || "Keep Editing"
                }
                discardButtonText={translateString("Discard") || "Discard"}
                secondaryButton={
                  props.secondaryButton
                    ? {
                        ...props.secondaryButton,
                        title:
                          translateString(props.secondaryButton.title) ||
                          props.secondaryButton.title,
                        disabled:
                          props.isLoading ||
                          props.isBodyLoading ||
                          props.secondaryButton.disabled,
                      }
                    : undefined
                }
              />
            </div>
          </div>
        </div>
      </div>
    </ModalDepthContext.Provider>
  );

  const portaledContent: ReactElement =
    props.portalWrapperTestId || props.portalWrapperClassName ? (
      <div
        {...(props.portalWrapperClassName
          ? { className: props.portalWrapperClassName }
          : {})}
        {...(props.portalWrapperTestId
          ? { "data-testid": props.portalWrapperTestId }
          : {})}
      >
        {modalElement}
      </div>
    ) : (
      modalElement
    );

  return portalTarget
    ? createPortal(portaledContent, portalTarget)
    : portaledContent;
};

export default Modal;
