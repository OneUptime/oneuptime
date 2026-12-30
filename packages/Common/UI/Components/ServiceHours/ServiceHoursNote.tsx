import OneUptimeDate from "../../../Types/Date";
import { ServiceHoursOfRecord } from "../../../Utils/ServiceHours";
import {
  DURING_SERVICE_HOURS,
  getServiceHoursNote,
} from "../../Utils/ServiceHoursText";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export const SERVICE_HOURS_NOTE_TEST_ID: string = "service-hours-note";

export interface ComponentProps {
  // What the numbers beside it are of: an SLO, or a status page.
  record: ServiceHoursOfRecord | null | undefined;
  // The sentence, when it is another than "Measured during service hours: ...".
  template?: string | undefined;
  // "During service hours", with the hours under the pointer: in a table.
  isBrief?: boolean | undefined;
  // What it is where it stands: a paragraph, or a value of a list's term.
  as?: "p" | "dd" | undefined;
  className?: string | undefined;
}

/*
 * The quiet line beside numbers that are measured during service hours
 * (#1599), with the hours. Nothing for a record measured around the clock.
 */
const ServiceHoursNote: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const Tag: "p" | "dd" = props.as || "p";
  const note: string | null = getServiceHoursNote(
    props.record,
    {
      translator: translator,
      use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
    },
    props.template,
  );

  if (!note) {
    return <></>;
  }

  return (
    <Tag
      className={`text-xs text-gray-500 ${props.className || ""}`.trim()}
      data-testid={SERVICE_HOURS_NOTE_TEST_ID}
      title={props.isBrief ? note : undefined}
    >
      {props.isBrief ? translator.translateText(DURING_SERVICE_HOURS) : note}
    </Tag>
  );
};

export default ServiceHoursNote;
