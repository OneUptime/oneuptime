import {
  AcknowledgeableRecord,
  Acknowledger,
  getAcknowledger,
} from "./Acknowledger";
import RecordActorType from "Common/Types/Database/RecordActor";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { RecordActivityActor } from "Common/UI/Components/Detail/DetailRecordActivity";
import { getRecordActorText } from "Common/UI/Components/Detail/DetailRecordLine";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import PeopleAvatar, {
  AvatarIcon,
  PeopleAvatarSize,
} from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { TABLE_SHRINKABLE_ATTRIBUTE } from "Common/UI/Components/Table/TableLayout";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Who acknowledged a record, in the lists of incidents, alerts and their
 * episodes: their picture and their name, and since when under the pointer
 * (#21627). So a responder sees what is taken, and by whom, without opening
 * one record after another.
 *
 *   - A person is their picture, or their initials, on the row's 24px line,
 *     as the Owners column draws one, with the name beside it.
 *   - What is no person says what it is ("API key", "Workflow",
 *     "OneUptime") beside an icon, and never looks like one.
 *   - Nobody is the quiet dash of every empty cell.
 */

// What stands where a person's picture would for what is not one.
const ACTOR_ICONS: Record<RecordActorType, IconProp> = {
  [RecordActorType.User]: IconProp.User,
  [RecordActorType.MasterAdmin]: IconProp.User,
  [RecordActorType.McpClient]: IconProp.Terminal,
  [RecordActorType.ApiKey]: IconProp.Key,
  [RecordActorType.Workflow]: IconProp.Workflow,
  [RecordActorType.System]: IconProp.Automation,
};

interface PictureProps {
  acknowledger: Acknowledger;
  size: PeopleAvatarSize;
  className?: string | undefined;
}

/*
 * The picture under a state whose column is narrow - "Bestätigt" is, and so
 * is a state in Japanese - gives its room to the name
 * (TABLE_FOLDED_VALUE_WIDTH_THE_COLUMNS_CLASS_NAME).
 */
const HIDDEN_IN_A_NARROW_COLUMN_CLASS_NAME: string =
  "[@container(max-width:6.99rem)]:hidden";

// Decoration: the name beside it says who it is.
const Picture: FunctionComponent<PictureProps> = (
  props: PictureProps,
): ReactElement => {
  const { by, userId, hasProfilePicture } = props.acknowledger;

  return (
    <span
      aria-hidden="true"
      className={`inline-flex flex-shrink-0 ${props.className || ""}`}
    >
      {by.personName ? (
        <PeopleAvatar
          item={{
            kind: PeoplePickerKind.User,
            name: by.personName,
            userId: userId,
            hasProfilePicture: hasProfilePicture,
          }}
          size={props.size}
        />
      ) : (
        <AvatarIcon icon={ACTOR_ICONS[by.type]} size={props.size} />
      )}
    </span>
  );
};

export interface ComponentProps {
  acknowledger: Acknowledger;
}

const AcknowledgedBy: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { by, at } = props.acknowledger;
  // "Ada Lovelace via an MCP client" is said whole under the pointer.
  const whole: string = getRecordActorText(by, translator);
  const name: string = by.personName || whole;

  const details: ReactElement = (
    <div className="flex min-w-[180px] items-center gap-3 p-1.5">
      <Picture acknowledger={props.acknowledger} size="md" />
      <div className="flex min-w-0 flex-col">
        <IsolatedLine
          text={whole}
          className="break-words text-sm font-semibold text-gray-900"
        />
        <div className="text-xs text-gray-500">
          {translator.translateTemplate("Acknowledged {{time}}", {
            time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(at),
          })}
        </div>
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
   * own (flex, not inline-flex): under
   * a state that needs the column's title before the name
   * (isStateSayingAcknowledged), the two side by side made the State column
   * 117px wider, which it took from the columns beside it.
   */
  return (
    <Tooltip richContent={details} isShownOnFirstTap={true}>
      <span
        title=""
        data-testid="acknowledged-by"
        data-actor-type={by.type}
        className="flex w-fit min-w-0 max-w-full cursor-default items-start gap-2"
        {...{ [TABLE_SHRINKABLE_ATTRIBUTE]: "true" }}
      >
        <Picture
          acknowledger={props.acknowledger}
          size="chip"
          className={HIDDEN_IN_A_NARROW_COLUMN_CLASS_NAME}
        />
        <IsolatedLine
          as="span"
          text={name}
          className="line-clamp-2 min-w-0 text-ellipsis break-words"
          dataTestId="acknowledged-by-name"
        />
      </span>
    </Tooltip>
  );
};

/*
 * The cell of a record. Nobody is the dash itself rather than an element
 * that draws one: a phone's card leaves such a field out, and a folded line
 * is not drawn for it (isEmptyValueElement).
 */
export const getAcknowledgedByElement: (
  record: AcknowledgeableRecord,
) => ReactElement = (record: AcknowledgeableRecord): ReactElement => {
  const acknowledger: Acknowledger | null = getAcknowledger(record);

  if (acknowledger) {
    return <AcknowledgedBy acknowledger={acknowledger} />;
  }

  // One from before OneUptime kept what did it has a time, and names nobody.
  return (
    <TableEmptyValue
      screenReaderText={
        record.acknowledgedAt ? undefined : "Nobody acknowledged it"
      }
    />
  );
};

// What an export of the list writes for it.
export const getAcknowledgedByExportValue: (
  record: AcknowledgeableRecord,
  translator: Translator,
) => string = (
  record: AcknowledgeableRecord,
  translator: Translator,
): string => {
  const by: RecordActivityActor | undefined = getAcknowledger(record)?.by;

  return by ? getRecordActorText(by, translator) : "";
};

export default AcknowledgedBy;
