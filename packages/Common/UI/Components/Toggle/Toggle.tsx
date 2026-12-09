import FieldError from "../Forms/Fields/FieldError";
import {
  BUTTON_DISABLED_CLASS_NAME,
  BUTTON_DISABLED_CURSOR_CLASS_NAME,
} from "../Button/ButtonStates";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";
import Tooltip from "../Tooltip/Tooltip";
import readAsWritten from "../IsolatedText/ReadAsWritten";
import Icon from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import useTranslateValue, { TranslatableValue } from "../../Utils/Translation";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";

export interface ComponentProps {
  onChange: (value: boolean) => void;
  initialValue?: boolean | undefined;
  value?: boolean | undefined;
  onFocus?: () => void;
  onBlur?: () => void;
  tabIndex?: number | undefined;
  /*
   * The label, drawn beside the switch. It is a real <label> for the switch:
   * it names it, and pressing it flips the switch, the way a checkbox's label
   * ticks the box.
   */
  title?: string | ReactElement | undefined;
  /*
   * Help under the title. It describes the switch (aria-describedby) rather
   * than naming it, so a screen reader says "Secret, switch, off" and then
   * the sentence, instead of reading the whole sentence out as the name.
   */
  description?: string | ReactElement | undefined;
  error?: string | undefined;
  dataTestId?: string | undefined;
  // In English, looked up here - unless isTooltipTranslated says.
  tooltip?: string | undefined;
  /*
   * The tooltip is in the reader's words already: why the switch is locked,
   * as a permission check words it, or a sentence the page built around a
   * value. Drawn as given, never looked up again (#8423): looked up again, a
   * translation that is itself an English key reads as another word, as
   * the Spanish "Red" (Network) read "Rojo".
   */
  isTooltipTranslated?: boolean | undefined;
  ariaLabelledby?: string | undefined;
  /*
   * Additional element ids that describe a switch whose description sits
   * outside Toggle (for example, a right-aligned settings row).
   */
  ariaDescribedby?: string | undefined;
  /*
   * The name of a switch with no title beside it - in a table row, or as the
   * value of a filter - where what it is for is written somewhere else.
   * Ignored when there is a title or `ariaLabelledby`.
   */
  ariaLabel?: string | undefined;
  /*
   * The aria label is in the reader's words already: a sentence the page
   * builds around a value, or a front end's own keyed text. Said as given,
   * never looked up again (#7790). Left unset, it is English, looked up here.
   */
  isAriaLabelTranslated?: boolean | undefined;
  /*
   * The switch's id, for a <label htmlFor> the page draws itself. One is
   * generated otherwise.
   */
  id?: string | undefined;
  /*
   * Presses are ignored and the switch says so (aria-disabled) - while the
   * value it shows is being saved, say. Deliberately not the native
   * `disabled` attribute: that would throw keyboard focus off a switch the
   * user just pressed, and it is still the element they are on.
   */
  disabled?: boolean | undefined;
}

/*
 * The switch is drawn the way the rest of OneUptime draws its controls: a
 * filled pill with a white knob that slides across it, no outline.
 *
 *   Off - a gray-300 track, the grey every input, dropdown and checkbox in
 *         the product has for its edge, with the white knob at the start
 *         (the left; the right on a page that reads right to left).
 *   On  - the brand indigo-600 of every primary button, the knob at the
 *         end.
 *
 * The knob is the same white disc in both states, with the small shadow
 * that sets it off the track; only its side changes. Which side it is on,
 * and a track that goes from light grey to dark indigo (4.3:1 between the
 * two), tell the states apart without telling them by hue alone.
 *
 * The outlined design before this one (a white track with a gray-500
 * outline and a gray-500 dot that grew into a disc with a tick) did not
 * look like anything else in the product. The pale gray-200 track before
 * that one all but disappeared on a white form; gray-300 is the one step
 * darker that keeps the classic look.
 *
 * The dark theme recolours these through the [data-ou-toggle-*] rules in
 * Common/UI/Styles/Theme.css: indigo-600 is under 3:1 on a dark card, and
 * the theme's own gray-300 would be as light as the "on" indigo there. Keep
 * every colour class here a literal string, so that sheet and the suites
 * holding it to these classes can see it.
 */
export const TOGGLE_TRACK_BASE_CLASS: string =
  "relative inline-flex h-6 w-11 flex-shrink-0 items-center rounded-full border-2 border-transparent transition-colors duration-200 ease-in-out motion-reduce:transition-none focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

export const TOGGLE_TRACK_OFF_CLASS: string = "bg-gray-300";

export const TOGGLE_TRACK_ON_CLASS: string = "bg-indigo-600";

/*
 * Hover only where a press would do something, one shade deeper in each
 * state - on, the same indigo-700 a primary button deepens to.
 */
export const TOGGLE_TRACK_OFF_HOVER_CLASS: string = "hover:bg-gray-400";

export const TOGGLE_TRACK_ON_HOVER_CLASS: string = "hover:bg-indigo-700";

export const TOGGLE_TRACK_ENABLED_CLASS: string = "cursor-pointer";

/*
 * Disabled controls are exempt from the contrast rule; dimming the whole
 * switch is what tells one apart from a switch that can be pressed - as
 * every locked button is dimmed (BUTTON_DISABLED_CLASS_NAME).
 */
export const TOGGLE_TRACK_DISABLED_CLASS: string = BUTTON_DISABLED_CLASS_NAME;

/*
 * 20px, filling the track's height inside its 2px clear border.
 *
 * Both clear borders are for Windows High Contrast (forced colours), which
 * paints every background the page colour and drops shadows, but draws a
 * transparent border in the text colour: the track keeps its outline there
 * and the knob a ring of its own, so which side it is on still shows. With
 * no border on the knob, on and off looked the same in that mode.
 */
export const TOGGLE_KNOB_BASE_CLASS: string =
  "pointer-events-none inline-block h-5 w-5 rounded-full border border-transparent bg-white shadow transition duration-200 ease-in-out motion-reduce:transition-none";

export const TOGGLE_KNOB_OFF_CLASS: string = "translate-x-0";

export const TOGGLE_KNOB_ON_CLASS: string = "translate-x-5";

/*
 * On a page that reads right to left the knob starts at the right of the
 * track (it is the row's first item), so on slides it the other way: left
 * by the same 20px. A translate does not follow the reading direction by
 * itself, and translate-x-5 pushed the knob out past the track's right end.
 */
export const TOGGLE_KNOB_ON_RIGHT_TO_LEFT_CLASS: string =
  "[&:dir(rtl)]:-translate-x-5";

/*
 * THE HELP ICON AFTER THE TITLE, AND WHAT IT SAYS - most often why a switch
 * is locked ("You need one of these permissions: Project Owner, Project
 * Admin."), sometimes what the switch does.
 *
 * It was an icon in a tooltip that opened on hover alone: on a phone a tap
 * showed the words for a moment and took them away again as the finger
 * lifted (Chrome sends mouseleave then), so a locked switch never said why,
 * and the keyboard could not reach it at all. It is a real button now:
 *
 *   - a tap (or a click) shows the words and keeps them until the next one
 *     (Tooltip's isShownOnPress), as a locked menu item's reason does;
 *   - hovering shows them, as before;
 *   - Tab reaches it after the switch, and its focus shows them;
 *   - a screen reader hears it as "About <title>", described by the words.
 *     The switch is still described by them too, so whoever is on the switch
 *     hears why it is locked without moving.
 *
 * A press does nothing else: it is not part of the label, so it never flips
 * the switch, and it is swallowed, so a row or a card around the switch
 * that acts on a click or a key never hears it (as InfoTooltip does).
 *
 * 24px square, the row's own line height: the 16px question mark was too
 * small a thing to tap. The keyboard's focus ring is drawn inside the
 * square, around the question mark (ring-inset): drawn outside it, 2px
 * from the title, the ring ran into the title's last letter.
 */
export const TOGGLE_HELP_BUTTON_CLASS_NAME: string =
  "ml-0.5 inline-flex h-6 w-6 cursor-help items-center justify-center rounded-full align-top text-gray-400 transition-colors duration-150 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500";

/*
 * The title's line, which the help button ends. A title that wraps takes
 * its last word down with the button (text-wrap: pretty), so the button
 * never sits on a line of its own: on a phone "When filters match, create
 * an alert" filled its line and left the question mark alone under it.
 */
export const TOGGLE_TITLE_LINE_CLASS_NAME: string =
  "text-sm leading-6 text-pretty";

export const TOGGLE_HELP_BUTTON_TEST_ID: string = "toggle-help";

// Its name: what it tells about, the switch's title (InfoTooltip's words).
export const TOGGLE_HELP_BUTTON_NAME_TEMPLATE: string =
  translationKey("About {{label}}");

// ...or, for a switch with no name of its own to give, just "Help".
export const TOGGLE_HELP_BUTTON_FALLBACK_NAME: string = translationKey("Help");

export interface ToggleClassNames {
  track: string;
  knob: string;
}

export interface ToggleVisualState {
  isChecked: boolean;
  isDisabled: boolean;
}

export const getToggleClassNames: (
  state: ToggleVisualState,
) => ToggleClassNames = (state: ToggleVisualState): ToggleClassNames => {
  const trackParts: Array<string> = [
    TOGGLE_TRACK_BASE_CLASS,
    state.isChecked ? TOGGLE_TRACK_ON_CLASS : TOGGLE_TRACK_OFF_CLASS,
  ];

  if (state.isDisabled) {
    trackParts.push(TOGGLE_TRACK_DISABLED_CLASS);
  } else {
    trackParts.push(
      TOGGLE_TRACK_ENABLED_CLASS,
      state.isChecked
        ? TOGGLE_TRACK_ON_HOVER_CLASS
        : TOGGLE_TRACK_OFF_HOVER_CLASS,
    );
  }

  return {
    track: trackParts.join(" "),
    knob: `${TOGGLE_KNOB_BASE_CLASS} ${
      state.isChecked
        ? `${TOGGLE_KNOB_ON_CLASS} ${TOGGLE_KNOB_ON_RIGHT_TO_LEFT_CLASS}`
        : TOGGLE_KNOB_OFF_CLASS
    }`,
  };
};

const Toggle: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString, translateValue } = useTranslateValue();
  const translator: Translator = useTranslator();
  const uniqueId: string = useId();
  const switchId: string = props.id || `toggle-${uniqueId}`;
  const labelId: string = `toggle-label-${uniqueId}`;
  const descriptionId: string = `toggle-description-${uniqueId}`;
  const tooltipId: string = `toggle-tooltip-${uniqueId}`;
  const errorId: string = `toggle-error-${uniqueId}`;
  /*
   * From `value` when there is one, as the effect below would set it. Read
   * from initialValue alone, a switch whose value starts on painted "off"
   * for its first frame and then slid across - on every form that opened
   * with one switched on.
   */
  const [isChecked, setIsChecked] = useState<boolean>(
    props.value !== undefined
      ? Boolean(props.value)
      : Boolean(props.initialValue),
  );

  useEffect(() => {
    if (props.value !== undefined) {
      if (props.value) {
        setIsChecked(true);
      } else {
        setIsChecked(false);
      }
    }
  }, [props.value]);

  type HandleChangeFunction = (content: boolean) => void;

  const handleChange: HandleChangeFunction = (content: boolean): void => {
    setIsChecked(content);
    props.onChange(content);
  };

  /*
   * Looked up like every other Common control's copy. A form field hands
   * these over already translated; a translated sentence is not a key, so
   * the second lookup gives it back unchanged.
   */
  const title: TranslatableValue = translateValue(props.title);
  const description: TranslatableValue = translateValue(props.description);
  const tooltip: string | undefined = props.isTooltipTranslated
    ? props.tooltip
    : translateString(props.tooltip);
  const ariaLabel: string | undefined = props.isAriaLabelTranslated
    ? props.ariaLabel
    : translateString(props.ariaLabel);

  const hasTitle: boolean = Boolean(title);
  const hasDescription: boolean = Boolean(description);
  const isDisabled: boolean = Boolean(props.disabled);

  const classNames: ToggleClassNames = getToggleClassNames({
    isChecked: isChecked,
    isDisabled: isDisabled,
  });

  const describedBy: Array<string> = [];

  if (props.ariaDescribedby) {
    describedBy.push(props.ariaDescribedby);
  }

  if (hasDescription) {
    describedBy.push(descriptionId);
  }

  /*
   * The help icon's words describe the switch too: whoever is on a locked
   * switch hears why without moving to the icon.
   */
  if (tooltip) {
    describedBy.push(tooltipId);
  }

  /*
   * "About <title>" - the title as it is written, translated with the
   * sentence (a sentence is all in the reader's language or all in
   * English). A switch with no title is named by its ariaLabel; one with
   * neither, or a title that is not words, is "Help".
   */
  const helpSubject: string | undefined =
    typeof props.title === "string" && props.title.trim()
      ? props.title
      : props.ariaLabel?.trim() || undefined;
  // An aria label in the reader's words already goes in as it is.
  const isHelpSubjectTranslated: boolean = Boolean(
    props.isAriaLabelTranslated && helpSubject !== props.title,
  );

  const helpButtonName: string = helpSubject
    ? translator.translateTemplate(TOGGLE_HELP_BUTTON_NAME_TEMPLATE, {
        label: isHelpSubjectTranslated
          ? helpSubject
          : translatableTerm(helpSubject),
      })
    : translator.translateText(TOGGLE_HELP_BUTTON_FALLBACK_NAME) ||
      TOGGLE_HELP_BUTTON_FALLBACK_NAME;

  if (props.error) {
    describedBy.push(errorId);
  }

  const ariaLabelledby: string | undefined =
    props.ariaLabelledby || (hasTitle ? labelId : undefined);

  return (
    <div>
      <div className="flex items-start gap-3">
        <button
          id={switchId}
          onClick={() => {
            /*
             * Before handleChange, which flips the switch's own copy of its
             * value: flipped and then refused by the caller, that copy would
             * no longer match `value`, and nothing re-syncs it until `value`
             * itself changes - a disabled switch pressed from the keyboard
             * would go on showing the state it was refused.
             */
            if (props.disabled) {
              return;
            }

            if (props.onFocus) {
              props.onFocus();
            }
            if (props.onBlur) {
              props.onBlur();
            }
            /*
             * handleChange already calls props.onChange. Calling it a second
             * time here ran every consumer's handler twice per click, which an
             * idempotent handler never notices and a non-idempotent one cannot
             * survive. The monitor criteria switches are one click away from
             * that: they seed a blank incident / alert row on the way on, and
             * only the "is the array still empty" guard around that seed kept
             * the second pass from adding a second row.
             */
            handleChange(!isChecked);
          }}
          onFocus={() => {
            if (props.onFocus) {
              props.onFocus();
            }
          }}
          data-testid={props.dataTestId}
          onBlur={() => {
            if (props.onBlur) {
              props.onBlur();
            }
          }}
          tabIndex={props.tabIndex}
          type="button"
          className={classNames.track}
          data-ou-toggle-track=""
          role="switch"
          aria-checked={isChecked ? "true" : "false"}
          aria-disabled={props.disabled ? "true" : undefined}
          aria-labelledby={ariaLabelledby}
          aria-label={!ariaLabelledby && ariaLabel ? ariaLabel : undefined}
          aria-describedby={
            describedBy.length > 0 ? describedBy.join(" ") : undefined
          }
          aria-invalid={props.error ? "true" : undefined}
        >
          <span
            aria-hidden="true"
            className={classNames.knob}
            data-ou-toggle-knob=""
          />
        </button>
        {hasTitle || hasDescription || tooltip ? (
          <div className="min-w-0 flex-1">
            {hasTitle || tooltip ? (
              /*
               * Inline, not a flex row: a title that wraps keeps the help
               * icon after its last word rather than out at the far edge
               * (TOGGLE_TITLE_LINE_CLASS_NAME).
               */
              <div className={TOGGLE_TITLE_LINE_CLASS_NAME}>
                {hasTitle ? (
                  <label
                    id={labelId}
                    htmlFor={switchId}
                    className={`font-medium text-gray-900 ${
                      isDisabled
                        ? BUTTON_DISABLED_CURSOR_CLASS_NAME
                        : "cursor-pointer"
                    }`}
                  >
                    {/* The text in a span of its own, as FieldLabel has it. */}
                    <span>{title}</span>
                  </label>
                ) : (
                  <></>
                )}
                {tooltip ? (
                  /*
                   * A button the words are shown from on a tap, a click, a
                   * hover or the keyboard's focus
                   * (TOGGLE_HELP_BUTTON_CLASS_NAME).
                   */
                  <Tooltip
                    text={tooltip}
                    isTextTranslated={true}
                    isShownOnPress={true}
                    isTriggerAlreadyDescribed={true}
                  >
                    <button
                      type="button"
                      className={TOGGLE_HELP_BUTTON_CLASS_NAME}
                      data-testid={
                        props.dataTestId
                          ? `${props.dataTestId}-${TOGGLE_HELP_BUTTON_TEST_ID}`
                          : TOGGLE_HELP_BUTTON_TEST_ID
                      }
                      aria-label={helpButtonName}
                      aria-describedby={tooltipId}
                      onClick={(
                        event: React.MouseEvent<HTMLButtonElement>,
                      ): void => {
                        event.preventDefault();
                        event.stopPropagation();
                      }}
                      onKeyDown={(
                        event: React.KeyboardEvent<HTMLButtonElement>,
                      ): void => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.stopPropagation();
                        }
                      }}
                    >
                      <Icon className="h-4 w-4" icon={IconProp.Help} />
                    </button>
                  </Tooltip>
                ) : (
                  <></>
                )}
              </div>
            ) : (
              <></>
            )}
            {hasDescription ? (
              <div
                id={descriptionId}
                className={`text-sm text-gray-500 ${
                  hasTitle ? "" : "leading-6"
                }`}
              >
                {readAsWritten(description, translator.language)}
              </div>
            ) : (
              <></>
            )}
            {tooltip ? (
              <span id={tooltipId} className="sr-only">
                {tooltip}
              </span>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}
      </div>
      {props.error ? (
        <FieldError
          id={errorId}
          message={props.error}
          className={`mt-1 text-sm ${
            hasTitle || hasDescription ? "pl-14" : ""
          }`}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default Toggle;
