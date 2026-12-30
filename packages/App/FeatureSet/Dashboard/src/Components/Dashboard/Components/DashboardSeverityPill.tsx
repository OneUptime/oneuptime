import React, { FunctionComponent, ReactElement } from "react";
import Color from "Common/Types/Color";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export interface ComponentProps {
  // In the reader's words already (translateRecordName).
  name: string | undefined;
  color: Color | undefined;
}

/*
 * A SEVERITY ON THE INCIDENT AND ALERT LIST WIDGETS.
 *
 * The chip the Incidents and Alerts pages draw it in, as small as the state
 * beside it: a dot in the severity's color, its name in gray. The widgets
 * wrote the name in the color itself, and "Minor Incident", yellow in every
 * new project, read at 1.6:1 on a white card (#22104).
 *
 * A name of two words takes two lines where the widget is narrow, so the list
 * still fits it.
 */
const DashboardSeverityPill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!props.name) {
    return <TableEmptyValue isSmall={true} />;
  }

  return (
    <Pill
      isMinimal={true}
      size={PillSize.Small}
      color={props.color}
      text={props.name}
      isUserContent={true}
      isWrapping={true}
      isKeepingWordsWhole={true}
    />
  );
};

export default DashboardSeverityPill;
