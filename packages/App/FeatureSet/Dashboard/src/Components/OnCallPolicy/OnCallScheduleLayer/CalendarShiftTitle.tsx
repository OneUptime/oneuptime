import { OVERRIDE_TITLE_MARKER } from "./OverridePresentation";
import CalendarEventTitle from "Common/UI/Components/Calendar/CalendarEventTitle";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  // Who is on call in the block's hours.
  userName: string;
  // Whose hours they are, when someone else covers them.
  coversForUserName?: string | undefined;
}

/*
 * What a block of the final schedule's calendar says: who is on call and,
 * for hours that are someone else's, whose, on the line under it.
 *
 * In words - "for Alice Archer" - rather than with a line through Alice's
 * name: a line through a name is not read out, it says "gone" where the
 * shift is still theirs next week, and on a small coloured block it makes
 * the name hard to read.
 */
const CalendarShiftTitle: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.coversForUserName) {
    return <CalendarEventTitle title={props.userName} />;
  }

  return (
    <CalendarEventTitle
      title={props.userName}
      marker={OVERRIDE_TITLE_MARKER}
      subtitle={
        <TranslatedSentence
          template="for {{name}}"
          slots={{ name: <IsolatedText text={props.coversForUserName} /> }}
          renderText={(text: string): ReactElement => {
            return <span>{text}</span>;
          }}
        />
      }
    />
  );
};

export default CalendarShiftTitle;
