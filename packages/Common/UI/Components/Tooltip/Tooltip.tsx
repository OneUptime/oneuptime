import Tippy from "@tippyjs/react";
import { Instance, Placement, Plugin } from "tippy.js";
import React, {
  cloneElement,
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import "tippy.js/dist/tippy.css";
import "tippy.js/themes/light-border.css";
import "tippy.js/animations/shift-away-subtle.css";
import "./Tooltip.css";
import useTranslateValue from "../../Utils/Translation";
import { wasLastInputFromKeyboard } from "../../Utils/InputModality";
import { TOOLTIP_PLUGINS } from "./TooltipEscape";
import { getTooltipLayer, keepTabOrder } from "./TooltipLayer";
import { hideOnPress, isPutAwayByPress } from "./TooltipPress";
import { showOnFirstTap } from "./TooltipTap";

export interface ComponentProps {
  // In English, looked up here - unless one of the two flags below is set.
  text?: string | undefined;
  /*
   * The text is in the reader's words already: a sentence the page built
   * around a value, a front end's own keyed text, or words a control looked
   * up itself and hands on (Button's tooltip). Drawn as given, never looked
   * up again (#8226): looked up again, a translation that is also an
   * English key reads as another word, as the Spanish "Red" (Network) read
   * "Rojo". The looked-up-once guard (PlaceholderLookedUpOnceEverywhere)
   * holds every <Tooltip text> to this flag.
   */
  isTextTranslated?: boolean | undefined;
  /*
   * The text is words someone wrote - a label's description reads as its
   * owner wrote it (#8067) - drawn as given, never looked up: a
   * description that is also an English key read as another word. A
   * badge's hover tip marked as written (Pill's isTooltipUserContent) comes
   * here too.
   */
  isTextUserContent?: boolean | undefined;
  children: ReactElement;
  richContent?: ReactElement | undefined;
  // Large collections can wait to create a tooltip until first opened.
  lazy?: boolean | undefined;
  /*
   * Rich tooltips are interactive by default: the pointer can move onto one
   * to read, select or press what is in it, and Tab goes through its links
   * and buttons as if it sat right after its trigger (TooltipLayer's
   * keepTabOrder). Pass false for rich content with nothing to click or
   * select: it then hides as the pointer leaves its trigger. Interactive or
   * not, every tooltip is drawn on the page's body, where no table cell,
   * scrolling list or card its trigger is in can cut it off (#9769).
   */
  interactive?: boolean | undefined;
  /*
   * The trigger already points aria-describedby at this same text, which it
   * does when the text must be announced whether or not the tooltip is showing
   * (a locked menu item saying why it is locked). Tippy's own describedby would
   * then have it read twice, so leave it off.
   */
  isTriggerAlreadyDescribed?: boolean | undefined;
  /*
   * Show on focus only when the keyboard moved it there; hover still shows
   * it. For a trigger a script focuses after a click: a menu opened with the
   * mouse focuses its first item, so that item's tooltip popped up at once,
   * unasked, over whatever was under it - and, drawn before the menu had
   * settled, beside the place the menu opened from rather than the item.
   * From the keyboard it still shows the moment the item takes focus.
   */
  isShownOnKeyboardFocusOnly?: boolean | undefined;
  /*
   * The trigger is a box around what takes the focus - a Link, which hands
   * out no reference to its element - so focus inside it shows the tooltip.
   */
  isShownOnFocusWithin?: boolean | undefined;
  /*
   * Which side of its trigger the tooltip opens on: "top" unless given.
   * fallbackPlacements are the sides it may move to, in order, when that one
   * has no room. An item of a menu opens to the side, so the reason a locked
   * item gives never covers the items above it (MoreMenuItem).
   */
  placement?: Placement | undefined;
  fallbackPlacements?: Array<Placement> | undefined;
  /*
   * A press - a click, or a tap - shows it and keeps it shown until the next
   * one, on the trigger or anywhere else, whatever the pointer does in
   * between. For a button that only explains, an (i), and for a locked
   * control: on a phone nothing hovers, and the tap is how a person asks. Any
   * other button's tooltip goes as it is pressed (TooltipPress).
   */
  isShownOnPress?: boolean | undefined;
  /*
   * For a trigger inside something that opens on a tap - an owner's avatar
   * in a list's card, which opens the record. On a touch screen the first
   * tap on the trigger shows the tooltip and is its alone: the card does
   * not open. It stays once the finger lifts; a second tap on the trigger,
   * or a tap anywhere else on the card, goes on to the card as before, and
   * puts the tooltip away (TooltipTap, #9866). A mouse hovers first, and
   * its click goes on to the card as it always did.
   */
  isShownOnFirstTap?: boolean | undefined;
  /*
   * What it says now is what the press on its trigger did - "Copied!" over
   * the button that copies. A press puts a control's tooltip away; this one
   * shows for as long as it is true, to a person who is still there, and goes
   * by itself (TooltipPress).
   */
  isAnswerToPress?: boolean | undefined;
  /*
   * Put away, and not shown again while true: for a trigger that has opened
   * something right beside it - the header's commander, whose "Click to
   * reassign" would otherwise hang over the list it opened whenever the
   * pointer crossed the name. Shown again on the next hover or focus once
   * false.
   */
  isHidden?: boolean | undefined;
}

interface PopupProps extends ComponentProps {
  reference?: HTMLElement | undefined;
}

// What a focus-triggered show says it was triggered by (Tippy's onTrigger).
const FOCUS_TRIGGERS: Array<string> = ["focus", "focusin"];

/*
 * Escape puts it away (TooltipEscape), and so does a press on the link or
 * button it names (TooltipPress). Drawn on the body, it keeps its place in
 * the Tab order (TooltipLayer).
 */
const SHARED_TOOLTIP_PLUGINS: Array<Plugin> = [
  ...TOOLTIP_PLUGINS,
  hideOnPress,
  keepTabOrder,
];

// And a tap that is the tooltip's own (isShownOnFirstTap).
const FIRST_TAP_TOOLTIP_PLUGINS: Array<Plugin> = [
  ...SHARED_TOOLTIP_PLUGINS,
  showOnFirstTap,
];

const TooltipPopup: FunctionComponent<PopupProps> = (
  props: PopupProps,
): ReactElement => {
  const { translateString } = useTranslateValue();

  // The event that last asked this tooltip to show.
  const lastTriggerRef: React.MutableRefObject<string> = useRef<string>("");

  if (!props.text && !props.richContent) {
    return props.children;
  }

  const tooltipContent: ReactElement = props.richContent ? (
    props.richContent
  ) : (
    <span>
      {props.isTextTranslated || props.isTextUserContent
        ? props.text
        : translateString(props.text) ?? props.text}
    </span>
  );

  const isRich: boolean = Boolean(props.richContent);
  const focusTrigger: string = props.isShownOnFocusWithin ? "focusin" : "focus";

  const themeProps: { theme: string } | Record<string, never> = isRich
    ? { theme: "light-border" }
    : {};

  // False when it was not asked for: Tippy then leaves it hidden.
  const onShow: (tooltip: Instance) => false | undefined = (
    tooltip: Instance,
  ): false | undefined => {
    /*
     * A tooltip made on first use shows as it is made, without an event of
     * its own: the focus on its trigger says it was a focus.
     */
    const isFocus: boolean = lastTriggerRef.current
      ? FOCUS_TRIGGERS.includes(lastTriggerRef.current)
      : tooltip.reference.ownerDocument.activeElement === tooltip.reference;

    if (
      isFocus &&
      props.isShownOnKeyboardFocusOnly &&
      // Its own press focused the trigger, and this is what the press did.
      !props.isAnswerToPress &&
      !wasLastInputFromKeyboard()
    ) {
      return false;
    }

    return isPutAwayByPress(tooltip, isFocus) ? false : undefined;
  };

  // Read by the plugin of the same name (TooltipPress's hideOnPress).
  const pressProps: { isAnswerToPress: boolean } = {
    isAnswerToPress: Boolean(props.isAnswerToPress),
  };

  return (
    <Tippy
      /*
       * Deliberately no key. This used to carry key={Math.random()}, which
       * gives the element a different identity on every render and so unmounts
       * and remounts the child each time the parent re-renders. Tippy updates
       * its content from props perfectly well without that, and the remount
       * had two costs worth naming: a page that re-renders on a timer tore
       * down and rebuilt every tooltipped element under it (a status page
       * draws ninety of them per resource), and anything focused inside one
       * lost focus on every tick - which makes a keyboard-navigable widget
       * impossible to build under it.
       */
      content={tooltipContent}
      /*
       * Escape closes it, however it was opened, and leaves the focus where
       * it was; the Escape that closed it does not also close a dialog, menu
       * or panel around its trigger (TooltipEscape, WCAG 1.4.13). Tab goes
       * through what it holds as if it sat right after its trigger
       * (TooltipLayer).
       */
      plugins={
        props.isShownOnFirstTap
          ? FIRST_TAP_TOOLTIP_PLUGINS
          : SHARED_TOOLTIP_PLUGINS
      }
      /*
       * Drawn on the page's body, interactive or not - never inside its
       * trigger's parent, Tippy's own place for an interactive one, where a
       * table's cell, a list that scrolls sideways or a card cut it off
       * (#9769). Placed from there against the window's edges: it flips to
       * the other side, or slides along, where it has no room.
       */
      appendTo={getTooltipLayer}
      {...(props.reference
        ? { reference: props.reference, showOnCreate: true }
        : { children: props.children })}
      // Put away while what the trigger opened shows (isHidden).
      {...(props.isHidden ? { disabled: true } : {})}
      interactive={props.interactive ?? isRich}
      /*
       * A press shows it, and the next one, on the trigger or anywhere else,
       * puts it away (see isShownOnPress and isShownOnFirstTap); everything
       * else shows on hover and focus, and goes as its control is pressed
       * (TooltipPress).
       */
      trigger={
        props.isShownOnPress || props.isShownOnFirstTap
          ? `mouseenter ${focusTrigger} click`
          : `mouseenter ${focusTrigger}`
      }
      hideOnClick={
        props.isShownOnPress ? "toggle" : Boolean(props.isShownOnFirstTap)
      }
      /*
       * The press anywhere else, for isShownOnPress. Tippy's own way
       * (hideOnClick true) also calls off, as the mouse goes down, words that
       * have yet to come: a press on an (i) the pointer had only just reached
       * showed nothing.
       */
      onClickOutside={(tooltip: Instance): void => {
        if (props.isShownOnPress) {
          tooltip.clearDelayTimeouts();
          tooltip.hide();
        }
      }}
      maxWidth={isRich ? 380 : 350}
      delay={isRich ? [120, 80] : [0, 0]}
      duration={[150, 110]}
      animation="shift-away-subtle"
      placement={props.placement || "top"}
      {...(props.fallbackPlacements && props.fallbackPlacements.length > 0
        ? {
            popperOptions: {
              modifiers: [
                {
                  name: "flip",
                  options: {
                    fallbackPlacements: props.fallbackPlacements,
                  },
                },
              ],
            },
          }
        : {})}
      {...themeProps}
      {...pressProps}
      onTrigger={(_tooltip: Instance, event: Event): void => {
        lastTriggerRef.current = event.type;
      }}
      onShow={onShow}
      aria={{
        content: props.isTriggerAlreadyDescribed ? null : "describedby",
        /*
         * Tippy's default ("auto") stamps aria-expanded onto the trigger, but our
         * triggers are often plain non-interactive elements (e.g. uptime bars) whose
         * role does not support aria-expanded (WCAG 4.1.2). Disable it.
         */
        expanded: false,
      }}
    />
  );
};

const Tooltip: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [reference, setReference] = useState<HTMLElement | null>(null);

  if (!props.lazy || (!props.text && !props.richContent)) {
    return <TooltipPopup {...props} />;
  }

  /*
   * Keep the trigger in the same place before and after opening. Wrapping it
   * in Tippy on first interaction would replace the DOM node and lose focus.
   * Tippy attaches its normal hover, focus and interactive-hide handlers to
   * this external reference once, when the visitor first uses the tooltip.
   */
  const child: ReactElement<React.HTMLAttributes<HTMLElement>> = props.children;

  return (
    <>
      {cloneElement(child, {
        onMouseEnter: (event: React.MouseEvent<HTMLElement>) => {
          child.props.onMouseEnter?.(event);
          setReference(event.currentTarget);
        },
        onFocus: (event: React.FocusEvent<HTMLElement>) => {
          child.props.onFocus?.(event);
          setReference(event.currentTarget);
        },
      })}
      {reference && <TooltipPopup {...props} reference={reference} />}
    </>
  );
};

export default Tooltip;
