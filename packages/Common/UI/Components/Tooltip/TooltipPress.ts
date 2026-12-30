import { Instance, LifecycleHooks, Plugin, Props } from "tippy.js";
import { wasLastInputFromKeyboard } from "../../Utils/InputModality";

/*
 * A PRESS PUTS A TOOLTIP AWAY.
 *
 * A tooltip says what a link or a button is for. Once that is pressed - with
 * the mouse, a finger or the keyboard - it has said it, and from then on it
 * only covers what the press opened. It used to stay for as long as the
 * pointer rested there, and on a touch screen until something else was
 * tapped: a browser goes on hovering what a finger tapped, so the collapsed
 * side menu's names hung over the page a tap had opened (#22182).
 *
 * So a control's tooltip goes as the control is pressed, and a finger, which
 * presses what it reaches, never brings one up. It comes back when it is
 * asked for again: the pointer leaves the control and returns, or the
 * keyboard moves the focus to it. Nothing else asks for it:
 *
 *   - not the pointer that still rests there, also when the control is drawn
 *     anew under it: a Button is another element while it is busy;
 *   - not the focus a script hands back, as a dialog that was opened and
 *     closed with the mouse does.
 *
 * What does nothing when it is pressed keeps its tooltip, and a tap is how a
 * phone asks for it: a cut name, a badge, a time, a locked button's reason.
 * No caller says which of the two its trigger is. Whatever does something on
 * a press is a link or a button (ClickOnlyControlsGuard), so the press itself
 * tells. A button that only explains, an (i), says so once, where it is made
 * (Tooltip's isShownOnPress).
 *
 * One tooltip has something new to say after the press: "Copied!". It shows
 * for as long as that is so (Tooltip's isAnswerToPress).
 *
 * Kept apart from Tooltip.tsx so the rule is unit-testable on its own.
 */

// What does something when it is pressed.
export const CONTROL_SELECTOR: string = [
  "a[href]",
  "area[href]",
  "button",
  "input",
  "select",
  "textarea",
  "summary",
  "label",
  "[contenteditable='true']",
  "[role='button']",
  "[role='link']",
  "[role='menuitem']",
  "[role='menuitemcheckbox']",
  "[role='menuitemradio']",
  "[role='option']",
  "[role='tab']",
  "[role='switch']",
  "[role='checkbox']",
  "[role='radio']",
  "[role='combobox']",
].join(", ");

// A locked one does nothing: its tooltip says why, and stays to be read.
const LOCKED_CONTROL_SELECTOR: string = ":disabled, [aria-disabled='true']";

// The keys that press the control that has the focus.
const PRESS_KEYS: Array<string> = ["Enter", " "];

// The control a press lands on, when the press does something.
export const getPressedControl: (
  target: EventTarget | null,
) => Element | null = (target: EventTarget | null): Element | null => {
  const control: Element | null =
    target instanceof Element ? target.closest(CONTROL_SELECTOR) : null;

  return control && !control.matches(LOCKED_CONTROL_SELECTOR) ? control : null;
};

interface Press {
  control: Element;
  isByPointer: boolean;
  // Where it was pressed, and the control's own box then, in the window.
  x: number;
  y: number;
  box: DOMRect;
}

/*
 * The last press on a control, until the person moves on from it: the pointer
 * leaves the control, or another key than the one that pressed it is hit.
 */
let lastPress: Press | null = null;

// Every control a pointer has pressed.
const pressedByPointer: WeakSet<Element> = new WeakSet<Element>();

const isInBox: (box: DOMRect, x: number, y: number) => boolean = (
  box: DOMRect,
  x: number,
  y: number,
): boolean => {
  return (
    box.width > 0 &&
    box.height > 0 &&
    x >= box.left &&
    x <= box.right &&
    y >= box.top &&
    y <= box.bottom
  );
};

/*
 * Whether this trigger is what was pressed: the control, a box around it, or
 * something in it - or, once the control is gone from the page, what was
 * drawn in its place.
 */
const isTriggerOf: (trigger: Element, press: Press) => boolean = (
  trigger: Element,
  press: Press,
): boolean => {
  if (press.control.isConnected) {
    return trigger.contains(press.control) || press.control.contains(trigger);
  }

  return isInBox(trigger.getBoundingClientRect(), press.x, press.y);
};

interface PressProps extends Props {
  // What the tooltip says now is what the press did (Tooltip's isAnswerToPress).
  isAnswerToPress?: boolean | undefined;
}

/*
 * Whether a press leaves this one where it is: the press is what opens it
 * (isShownOnPress, isShownOnFirstTap), or it says what the press did.
 */
const staysOnPress: (tooltip: Instance<PressProps>) => boolean = (
  tooltip: Instance<PressProps>,
): boolean => {
  return (
    tooltip.props.trigger.includes("click") ||
    Boolean(tooltip.props.isAnswerToPress)
  );
};

// The tooltips that are showing, or starting to.
const shownTooltips: Set<Instance<PressProps>> = new Set<
  Instance<PressProps>
>();

const rememberPress: (press: Press) => void = (press: Press): void => {
  lastPress = press;

  // A copy: each tooltip leaves the set as it hides.
  for (const tooltip of Array.from(shownTooltips)) {
    if (isTriggerOf(tooltip.reference, press) && !staysOnPress(tooltip)) {
      tooltip.clearDelayTimeouts();
      tooltip.hide();
    }
  }
};

// As the mouse's button or the finger goes down, not once it is up again.
const onPointerDown: (event: MouseEvent) => void = (
  event: MouseEvent,
): void => {
  const control: Element | null = getPressedControl(event.target);

  if (!control) {
    lastPress = null;
    return;
  }

  pressedByPointer.add(control);
  rememberPress({
    control: control,
    isByPointer: true,
    x: event.clientX,
    y: event.clientY,
    box: control.getBoundingClientRect(),
  });
};

/*
 * The keyboard presses the control that has the focus, as Enter or Space goes
 * down; any other key moves on. Heard as a key, not as the click it makes:
 * a link that only acts makes none (Link's role="button").
 */
const onKeyDown: (event: KeyboardEvent) => void = (
  event: KeyboardEvent,
): void => {
  const control: Element | null = PRESS_KEYS.includes(event.key)
    ? getPressedControl(event.target)
    : null;

  if (!control) {
    lastPress = null;
    return;
  }

  const box: DOMRect = control.getBoundingClientRect();

  rememberPress({
    control: control,
    isByPointer: false,
    x: box.left + box.width / 2,
    y: box.top + box.height / 2,
    box: box,
  });
};

/*
 * The pointer moves on: it is over something else now. A page that draws the
 * control anew sends the same event with the pointer at rest, over what took
 * the control's place.
 */
const onPointerOver: (event: MouseEvent) => void = (
  event: MouseEvent,
): void => {
  if (!lastPress) {
    return;
  }

  const isStillThere: boolean = lastPress.control.isConnected
    ? lastPress.control.contains(event.target as Node)
    : isInBox(lastPress.box, event.clientX, event.clientY);

  if (!lastPress.isByPointer || !isStillThere) {
    lastPress = null;
  }
};

// Or it leaves the window.
const onMouseOut: (event: MouseEvent) => void = (event: MouseEvent): void => {
  if (event.relatedTarget === null) {
    lastPress = null;
  }
};

/*
 * One set of listeners for every tooltip, from the moment this module loads:
 * a tooltip made on first use (Tooltip's lazy) is made after the tap that
 * asked for it. Only on a document that can be listened to: a test without a
 * DOM may stand a bare one in, so a tooltip that starts to show asks again.
 */
export const listenForPresses: () => void = (() => {
  let isListening: boolean = false;

  return (): void => {
    if (
      isListening ||
      typeof document === "undefined" ||
      typeof document.addEventListener !== "function"
    ) {
      return;
    }

    isListening = true;

    document.addEventListener("pointerdown", onPointerDown, true);
    // Browsers and test environments that send mouse events alone.
    document.addEventListener("mousedown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerover", onPointerOver, true);
    document.addEventListener("mouseout", onMouseOut, true);
  };
})();

listenForPresses();

/*
 * Whether a tooltip that is about to show was put away by a press and has not
 * been asked for since. Tooltip asks as it shows, with what brought it up:
 * the focus, or else the pointer.
 */
export const isPutAwayByPress: (
  tooltip: Instance,
  isFocus: boolean,
) => boolean = (tooltip: Instance, isFocus: boolean): boolean => {
  if (staysOnPress(tooltip)) {
    return false;
  }

  if (
    lastPress &&
    // The keyboard's press says nothing about a pointer that comes over it.
    (isFocus || lastPress.isByPointer) &&
    isTriggerOf(tooltip.reference, lastPress)
  ) {
    return true;
  }

  const focused: Element | null = tooltip.reference.ownerDocument.activeElement;

  return (
    isFocus &&
    !wasLastInputFromKeyboard() &&
    Boolean(focused && pressedByPointer.has(focused))
  );
};

// Every shared tooltip's; the plugin's name is the prop it reads.
export const hideOnPress: Plugin<PressProps> = {
  name: "isAnswerToPress",
  defaultValue: false,
  fn: (tooltip: Instance<PressProps>): Partial<LifecycleHooks<PressProps>> => {
    let isAnswer: boolean = false;
    // Shown as the answer, and not asked for since.
    let isShownAsAnswer: boolean = false;

    const stopWatching: () => void = (): void => {
      shownTooltips.delete(tooltip);
    };

    return {
      onTrigger: (): void => {
        isShownAsAnswer = false;
      },
      onShow: (): void => {
        listenForPresses();
        shownTooltips.add(tooltip);
      },
      onHide: stopWatching,
      onDestroy: stopWatching,
      onAfterUpdate: (): void => {
        const wasAnswer: boolean = isAnswer;

        isAnswer = Boolean(tooltip.props.isAnswerToPress);

        if (isAnswer && !wasAnswer) {
          // To who is still there; whoever moved on has seen the control.
          if (lastPress && isTriggerOf(tooltip.reference, lastPress)) {
            isShownAsAnswer = true;
            tooltip.show();
          }
        } else if (!isAnswer && isShownAsAnswer) {
          isShownAsAnswer = false;
          /*
           * At once, not faded out: its words are the control's name again,
           * and would be read as it goes.
           */
          tooltip.unmount();
        }
      },
    };
  },
};
