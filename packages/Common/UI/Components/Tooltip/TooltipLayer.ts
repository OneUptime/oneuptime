import { Instance, LifecycleHooks, Plugin, PopperElement } from "tippy.js";
import {
  TOOLTIP_ROOT_SELECTOR,
  isInsideComponent,
} from "../../Types/UseComponentOutsideClick";
import { isRendered } from "./TooltipEscape";

/*
 * WHERE A TOOLTIP IS DRAWN, AND HOW THE KEYBOARD GOES THROUGH IT.
 *
 * Every tooltip of the shared Tooltip is drawn on the page's <body>, over
 * everything, and placed against its trigger from there: it opens on the
 * side it asks for and flips to the other side, or slides along, where the
 * window's edge leaves it no room. Nothing its trigger is in can cut it off.
 * Tippy draws an interactive tooltip - a rich one, by default - inside its
 * trigger's parent instead, so that Tab reaches what is in it, and there a
 * table's cell (which clips its value across, TableLayout), a list that
 * scrolls sideways or a card that rounds its corners cut it off: the owner
 * avatars of the first row of the Monitors list showed a tooltip with its
 * left and top missing (#9769). Popper, which places it, cannot see an
 * `overflow: clip` box, so it never moved it away from that edge either.
 *
 * From the body it still follows its trigger as the page or a box around
 * the trigger scrolls, and it goes when its trigger is scrolled out of
 * sight (Tooltip.css). The keyboard goes through one with links or buttons
 * in it (a day's incidents on an uptime bar) as if it sat right after its
 * trigger (keepTabOrder, below).
 *
 * A menu or a panel that opens from a control - a toolbar's Columns, the
 * Copy attributes menu - is drawn on the same layer, the same way
 * (LayeredPopover), and the glossary's definitions too (DefinedTerm).
 *
 * Kept apart from Tooltip.tsx so the rules are unit-testable on their own.
 */

/*
 * Tippy's appendTo: the body of the trigger's own document - or, while the
 * part of the page the trigger is in is shown full screen (a dashboard's
 * canvas, a session replay), that part. Full screen shows only the element
 * it was asked for, so a tooltip drawn on the body would not be seen at all
 * there (MoreMenu and SideOver portal into it for the same reason).
 */
export const getTooltipLayer: (reference: Element) => Element = (
  reference: Element,
): Element => {
  const fullscreenElement: Element | null =
    reference.ownerDocument.fullscreenElement || null;

  if (
    fullscreenElement &&
    fullscreenElement !== reference &&
    fullscreenElement.contains(reference)
  ) {
    return fullscreenElement;
  }

  return reference.ownerDocument.body;
};

// What a press of Tab can land on.
const TABBABLE_SELECTOR: string = [
  "a[href]",
  "area[href]",
  "button",
  "input",
  "select",
  "textarea",
  "iframe",
  "summary",
  "audio[controls]",
  "video[controls]",
  "[contenteditable]",
  "[tabindex]",
].join(", ");

// What Tab goes through in a tooltip, in the order it goes.
export const getTabbableElements: (container: Element) => Array<HTMLElement> = (
  container: Element,
): Array<HTMLElement> => {
  return Array.from(
    container.querySelectorAll<HTMLElement>(TABBABLE_SELECTOR),
  ).filter((element: HTMLElement): boolean => {
    return (
      element.tabIndex >= 0 &&
      !element.matches(":disabled") &&
      !(element instanceof HTMLInputElement && element.type === "hidden") &&
      !element.closest("[inert]") &&
      isRendered(element)
    );
  });
};

// Tab or Shift+Tab, and nothing else has made it its own.
const isTabPress: (event: KeyboardEvent) => boolean = (
  event: KeyboardEvent,
): boolean => {
  return (
    event.key === "Tab" &&
    !event.altKey &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.isComposing &&
    !event.defaultPrevented
  );
};

// Whether Tab goes through this one as if it sat after its trigger (keepTabOrder).
const keepsItsPlace: (layer: Instance) => boolean = (
  layer: Instance,
): boolean => {
  return layer.props.plugins.includes(keepTabOrder);
};

/*
 * Whether the keyboard goes through the tooltip from here: it shows, it can
 * be used, and it is drawn away from its trigger. One drawn right after its
 * trigger (appendTo "parent") is in the Tab order where it is.
 */
const isDrawnAwayFromTrigger: (layer: Instance) => boolean = (
  layer: Instance,
): boolean => {
  const triggerParent: Node | null = layer.reference.parentNode;

  return Boolean(
    layer.props.interactive &&
      layer.state.isVisible &&
      !layer.state.isDestroyed &&
      !(triggerParent && triggerParent.contains(layer.popper)),
  );
};

// What Tab goes through in the tooltip while it shows.
const getTabbablesOf: (layer: Instance) => Array<HTMLElement> = (
  layer: Instance,
): Array<HTMLElement> => {
  return isDrawnAwayFromTrigger(layer) ? getTabbableElements(layer.popper) : [];
};

const focusTriggerOf: (layer: Instance) => void = (layer: Instance): void => {
  const trigger: Element = layer.reference;

  if (trigger instanceof HTMLElement || trigger instanceof SVGElement) {
    trigger.focus({ preventScroll: true });
  }
};

/*
 * The one an element is drawn in, when it is in one: a date filter's
 * popover, for the button that opens its calendar.
 */
const getLayerAround: (element: Element) => Instance | null = (
  element: Element,
): Instance | null => {
  const layer: Instance | undefined = element.closest<PopperElement>(
    TOOLTIP_ROOT_SELECTOR,
  )?._tippy;

  return layer && keepsItsPlace(layer) ? layer : null;
};

// Whether one is open from this control that Tab goes into from it.
const hasLayerToTabInto: (control: EventTarget | null) => boolean = (
  control: EventTarget | null,
): boolean => {
  if (!(control instanceof Element)) {
    return false;
  }

  return Array.from(
    control.ownerDocument.querySelectorAll<PopperElement>(
      TOOLTIP_ROOT_SELECTOR,
    ),
  ).some((root: PopperElement): boolean => {
    const layer: Instance | undefined = root._tippy;

    return Boolean(
      layer &&
        layer.reference === control &&
        keepsItsPlace(layer) &&
        getTabbablesOf(layer).length > 0,
    );
  });
};

/*
 * A field the browser's own Tab goes through part by part - a date's month,
 * day and year - before it goes on. Which part has the focus is the
 * browser's to know: nothing on the page can read it.
 */
const FIELD_OF_PARTS_SELECTOR: string = [
  'input[type="date"]',
  'input[type="datetime-local"]',
  'input[type="month"]',
  'input[type="time"]',
  'input[type="week"]',
].join(", ");

/*
 * A Tab for the browser alone: what is in the tooltip hears it, and a dialog
 * around the trigger does not, which would take the focus back from what it
 * does not know as its own (Modal).
 */
const leaveTabToTheBrowser: (layer: Instance, event: KeyboardEvent) => void = (
  layer: Instance,
  event: KeyboardEvent,
): void => {
  layer.popper.addEventListener(
    "keydown",
    (heard: KeyboardEvent): void => {
      if (heard === event) {
        heard.stopPropagation();
      }
    },
    { once: true },
  );
};

/*
 * Tab, or Shift+Tab, pressed at a place in a tooltip.
 *
 * None that Tab stops at, and the focus is still in here: on something it
 * never stops at, a menu's item. It goes on as from past the last.
 */
const tabOnFrom: (layer: Instance, from: Node, event: KeyboardEvent) => void = (
  layer: Instance,
  from: Node,
  event: KeyboardEvent,
): void => {
  const tabbables: Array<HTMLElement> = getTabbablesOf(layer);

  /*
   * Where Tab goes from what has the focus: the next of the tooltip's own
   * after it, or before it with Shift - found by place, so a press on the
   * tooltip's frame or a line of its text goes on from there.
   */
  const next: HTMLElement | undefined = event.shiftKey
    ? tabbables
        .slice()
        .reverse()
        .find((element: HTMLElement): boolean => {
          return Boolean(
            from.compareDocumentPosition(element) &
              Node.DOCUMENT_POSITION_PRECEDING,
          );
        })
    : tabbables.find((element: HTMLElement): boolean => {
        return Boolean(
          from.compareDocumentPosition(element) &
            Node.DOCUMENT_POSITION_FOLLOWING,
        );
      });

  if (
    next &&
    from instanceof Element &&
    from.matches(FIELD_OF_PARTS_SELECTOR)
  ) {
    // Through its parts, and from the last one on to `next` by itself.
    leaveTabToTheBrowser(layer, event);
    return;
  }

  if (next) {
    event.preventDefault();
    next.focus();
    return;
  }

  if (event.shiftKey) {
    event.preventDefault();
    focusTriggerOf(layer);
    return;
  }

  /*
   * Past the last: from the trigger, with the tooltip put away first so
   * its own links are not where the browser goes next - and the show the
   * trigger's focus asked for dropped. Not prevented: the browser's own
   * Tab moves on from the trigger.
   */
  focusTriggerOf(layer);
  layer.clearDelayTimeouts();
  layer.hide();

  /*
   * A trigger in another one is not where the browser can go on from: that
   * one is drawn at the end of the page too. Tab goes on in it, as it does
   * from everything in it.
   */
  const around: Instance | null = getLayerAround(layer.reference);

  if (around && isDrawnAwayFromTrigger(around)) {
    tabOnFrom(around, layer.reference, event);
  }
};

/*
 * A TOOLTIP DRAWN ON THE BODY KEEPS ITS PLACE IN THE TAB ORDER.
 *
 * Drawn at the end of the page, a tooltip's links and buttons would come
 * after everything else on it - or, inside a dialog, never: the dialog
 * keeps Tab among its own controls. So while an interactive tooltip with
 * something to press in it shows:
 *
 *   - Tab on its trigger goes to the tooltip's first link or button;
 *   - Tab and Shift+Tab go through the tooltip's own, in order;
 *   - Shift+Tab on its first goes back to the trigger;
 *   - Tab on its last puts the tooltip away and goes on to what comes after
 *     the trigger. The browser moves on from the trigger itself, so a
 *     dialog that keeps Tab among its own controls (Modal) still decides
 *     where it goes, as it does from the trigger;
 *   - the focus leaving it for anything but its trigger puts it away.
 *
 * A tooltip with nothing to press in it, or one that is not interactive,
 * is not in the Tab order at all, and Tab goes on as if it were not there.
 * What the focus is on inside one that Tab never stops at - a menu's item,
 * reached with the arrow keys (LayeredPopover) - is past its last: Tab goes
 * on from the trigger, Shift+Tab back to it. Without that, Tab from a menu
 * drawn at the end of the page went on from the end of the page.
 *
 * One whose trigger is in another - a date filter's calendar, opened from
 * the filter's popover (#22133) - is part of that one: Tab goes into it and
 * comes out of it there, and the focus being in it leaves both open. And a
 * date's field keeps the browser's own Tab, through its month, day and year.
 *
 * Tab is answered before anything inside hears it (a capturing listener), so
 * a menu that closes itself on Tab, as the Copy attributes menu does, has
 * already handed the focus back to its trigger when it goes.
 */
export const keepTabOrder: Plugin = {
  name: "keepTabOrder",
  defaultValue: true,
  fn: (instance: Instance): Partial<LifecycleHooks> => {
    const onTriggerKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        !isTabPress(event) ||
        event.shiftKey ||
        event.target !== instance.reference
      ) {
        return;
      }

      const first: HTMLElement | undefined = getTabbablesOf(instance)[0];

      if (!first) {
        return;
      }

      event.preventDefault();
      first.focus();
    };

    const onTooltipKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (!isTabPress(event) || !isDrawnAwayFromTrigger(instance)) {
        return;
      }

      // Into what is open from the control it is pressed on, which answers it next.
      if (!event.shiftKey && hasLayerToTabInto(event.target)) {
        return;
      }

      tabOnFrom(instance, event.target as Node, event);
    };

    const onTooltipFocusOut: (event: FocusEvent) => void = (
      event: FocusEvent,
    ): void => {
      const to: EventTarget | null = event.relatedTarget;

      /*
       * Only for somewhere else on the page: the focus leaving the window
       * (another tab, another app) says nothing about the tooltip.
       */
      if (!(to instanceof Node)) {
        return;
      }

      // This one, and each it was opened from inside that the focus left too.
      let left: Instance | null = instance;

      while (
        left &&
        left.state.isVisible &&
        !isInsideComponent(left.popper, to) &&
        !left.reference.contains(to)
      ) {
        const around: Instance | null = getLayerAround(left.reference);

        left.hide();
        left = around;
      }
    };

    const stopListening: () => void = (): void => {
      instance.reference.removeEventListener(
        "keydown",
        onTriggerKeyDown as EventListener,
      );
      instance.popper.removeEventListener("keydown", onTooltipKeyDown, true);
      instance.popper.removeEventListener("focusout", onTooltipFocusOut);
    };

    return {
      onCreate: (): void => {
        instance.reference.addEventListener(
          "keydown",
          onTriggerKeyDown as EventListener,
        );
        // Before what is inside hears it.
        instance.popper.addEventListener("keydown", onTooltipKeyDown, true);
        instance.popper.addEventListener("focusout", onTooltipFocusOut);
      },
      onDestroy: stopListening,
    };
  },
};
