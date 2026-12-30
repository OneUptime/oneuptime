import {
  AcknowledgeableRecord,
  Acknowledger,
  getAcknowledger,
} from "./Acknowledger";
import OneUptimeDate from "Common/Types/Date";
import { RecordActivityActor } from "Common/UI/Components/Detail/DetailRecordActivity";
import { getRecordActorText } from "Common/UI/Components/Detail/DetailRecordLine";
import RecordActorValue from "Common/UI/Components/RecordActor/RecordActorValue";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Who acknowledged a record, in the lists of incidents, alerts and their
 * episodes: their picture and their name, and since when under the pointer
 * (#21627), as every list says who created a record (RecordActorValue). So a
 * responder sees what is taken, and by whom, without opening one record
 * after another. Nobody is the quiet dash of every empty cell.
 */

/*
 * The picture under a state whose column is narrow - "Bestätigt" is, and so
 * is a state in Japanese - gives its room to the name
 * (TABLE_FOLDED_VALUE_WIDTH_THE_COLUMNS_CLASS_NAME).
 */
const HIDDEN_IN_A_NARROW_COLUMN_CLASS_NAME: string =
  "[@container(max-width:6.99rem)]:hidden";

export interface ComponentProps {
  acknowledger: Acknowledger;
}

const AcknowledgedBy: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { by, at, userId, hasProfilePicture } = props.acknowledger;

  return (
    <RecordActorValue
      actor={by}
      userId={userId}
      hasProfilePicture={hasProfilePicture}
      time={translator.translateTemplate("Acknowledged {{time}}", {
        time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(at),
      })}
      pictureClassName={HIDDEN_IN_A_NARROW_COLUMN_CLASS_NAME}
      dataTestId="acknowledged-by"
    />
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
