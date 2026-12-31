import { getLineDirection } from "../../Utils/LineDirection";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import IsolatedText from "../IsolatedText/IsolatedText";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";

/*
 * WHAT A CALENDAR'S BLOCK SAYS: its title and, where a block is about two
 * people, a subtitle under it - who the one named covers for.
 *
 * A title longer than its day is wide was cut at the end of its first line
 * - "Alexandra Papadop..." - over a block that was empty to the end of its
 * shift (#16338). In a week and a day it now runs on for as many lines as its
 * block has room for, and is cut only where the block is full. Where a block
 * is one line high - in a month, in the strip over a week, a shift of an
 * hour - the title has that line, and the subtitle what the title leaves of
 * it. How many lines there are is Calendar.css's to say, from the block's own
 * height.
 *
 * The calendar draws it in every block. A page that draws its blocks itself
 * (Calendar's renderEventContent) puts it in its link or its button.
 */
export const CALENDAR_EVENT_TITLE_CLASS_NAME: string =
  "oneuptime-calendar-event-title";
export const CALENDAR_EVENT_TITLE_WITH_SUBTITLE_CLASS_NAME: string =
  "oneuptime-calendar-event-title--with-subtitle";
export const CALENDAR_EVENT_NAME_CLASS_NAME: string =
  "oneuptime-calendar-event-name";
export const CALENDAR_EVENT_MARKER_CLASS_NAME: string =
  "oneuptime-calendar-event-marker";
export const CALENDAR_EVENT_SUBTITLE_CLASS_NAME: string =
  "oneuptime-calendar-event-subtitle";

export interface ComponentProps {
  title: string;
  /*
   * Under the title, in the page's words, each piece of it an element: a
   * block one line high draws them as boxes on that line. "for Alice Archer"
   * is a TranslatedSentence whose words are spans.
   */
  subtitle?: ReactNode | undefined;
  /*
   * A sign before a title that has a subtitle, for the eye alone: the last
   * thing a narrow block loses, and what the subtitle says in words.
   */
  marker?: string | undefined;
}

const CalendarEventTitle: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * A title alone reads the way it is written: an English one on a Persian
   * page is cut at its own end ("Database upg..."), not at its start
   * ("...rade"). Its words are a piece of their own, as the two below are:
   * the line for the current time passes behind them, not behind the whole
   * width of the block (Calendar.css).
   */
  if (!props.subtitle) {
    return (
      <span
        className={CALENDAR_EVENT_TITLE_CLASS_NAME}
        dir={getLineDirection(props.title, translator.language)}
      >
        <span>{props.title}</span>
      </span>
    );
  }

  /*
   * Two lines of the page's: they read as the page does, and the names in
   * them each its own way.
   */
  return (
    <span
      className={`${CALENDAR_EVENT_TITLE_CLASS_NAME} ${CALENDAR_EVENT_TITLE_WITH_SUBTITLE_CLASS_NAME}`}
    >
      <span className={CALENDAR_EVENT_NAME_CLASS_NAME}>
        {props.marker ? (
          <>
            <span
              className={CALENDAR_EVENT_MARKER_CLASS_NAME}
              aria-hidden="true"
            >
              {props.marker}
            </span>{" "}
          </>
        ) : null}
        <IsolatedText text={props.title} />
      </span>{" "}
      <span className={CALENDAR_EVENT_SUBTITLE_CLASS_NAME}>
        {props.subtitle}
      </span>
    </span>
  );
};

export default CalendarEventTitle;
