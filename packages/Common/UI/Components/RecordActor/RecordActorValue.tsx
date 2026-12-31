import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { RecordActivityActor } from "../Detail/DetailRecordActivity";
import { getRecordActorText } from "../Detail/DetailRecordLine";
import IsolatedLine from "../IsolatedText/IsolatedLine";
import { TABLE_SHRINKABLE_ATTRIBUTE } from "../Table/TableLayout";
import Tooltip from "../Tooltip/Tooltip";
import RecordActorPicture from "./RecordActorPicture";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHO DID SOMETHING TO A RECORD, IN A LIST'S CELL (#22020): their picture
 * and their name, and under the pointer all that is known of them, and when.
 *
 *   - A person is their picture, or their initials, on the row's 24px line,
 *     as the Owners column draws one, with the name beside it.
 *   - What is no person is an icon beside the words the record's own line
 *     has for it ("Terraform (API key)", "Workflow", "OneUptime"), and never
 *     looks like one.
 *
 * Who created a record, and who acknowledged it (#21627). One that nobody
 * recorded is the list's to say.
 */

export interface ComponentProps {
  actor: RecordActivityActor;
  // The person's, for their picture.
  userId?: string | undefined;
  hasProfilePicture?: boolean | undefined;
  // When, in the reader's words: "Created Sep 30 2026, 14:25 BST".
  time?: string | undefined;
  // For a list that gives the picture's room to the name where it is narrow.
  pictureClassName?: string | undefined;
  /*
   * Drawn in place of the picture and the name where a list has no room for
   * them: a sentence with the name in it. The pointer is told the same.
   */
  children?: ReactElement | undefined;
  dataTestId: string;
}

/*
 * What a cell calls who it was: a person by their name alone - "Ada Lovelace
 * via an MCP client" is said whole under the pointer - and what is no person
 * as the record's own line does.
 */
export const getRecordActorName: (
  actor: RecordActivityActor,
  translator: Translator,
) => string = (actor: RecordActivityActor, translator: Translator): string => {
  return actor.personName || getRecordActorText(actor, translator);
};

const RecordActorValue: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const details: ReactElement = (
    <div className="flex min-w-[180px] items-center gap-3 p-1.5">
      <RecordActorPicture
        actor={props.actor}
        userId={props.userId}
        hasProfilePicture={props.hasProfilePicture}
        size="md"
      />
      <div className="flex min-w-0 flex-col">
        <IsolatedLine
          text={getRecordActorText(props.actor, translator)}
          className="break-words text-sm font-semibold text-gray-900"
        />
        {props.time ? (
          <div className="text-xs text-gray-500">{props.time}</div>
        ) : (
          <></>
        )}
      </div>
    </div>
  );

  /*
   * On a touch screen the first tap on it shows them, as an owner's does,
   * and the next opens the record. A name cut short needs no title of the
   * cell's (FullValueTitle) beside them: the empty one keeps it away.
   *
   * In a column of its own the name keeps to its line and ends in "...";
   * under another column's value, and on a phone's card, it wraps onto a
   * second line first, its picture beside the first. Always a line of its
   * own (flex, not inline-flex): under a state that needs the column's title
   * before the name (isStateSayingAcknowledged), the two side by side made
   * the State column 117px wider, which it took from the columns beside it.
   */
  if (props.children) {
    return (
      <Tooltip richContent={details} isShownOnFirstTap={true}>
        <span
          title=""
          data-testid={props.dataTestId}
          data-actor-type={props.actor.type}
          className="block cursor-default"
        >
          {props.children}
        </span>
      </Tooltip>
    );
  }

  return (
    <Tooltip richContent={details} isShownOnFirstTap={true}>
      <span
        title=""
        data-testid={props.dataTestId}
        data-actor-type={props.actor.type}
        className="flex w-fit min-w-0 max-w-full cursor-default items-start gap-2"
        {...{ [TABLE_SHRINKABLE_ATTRIBUTE]: "true" }}
      >
        <RecordActorPicture
          actor={props.actor}
          userId={props.userId}
          hasProfilePicture={props.hasProfilePicture}
          size="chip"
          className={props.pictureClassName}
        />
        <IsolatedLine
          as="span"
          text={getRecordActorName(props.actor, translator)}
          className="line-clamp-2 min-w-0 text-ellipsis break-words"
          dataTestId={`${props.dataTestId}-name`}
        />
      </span>
    </Tooltip>
  );
};

export default RecordActorValue;
