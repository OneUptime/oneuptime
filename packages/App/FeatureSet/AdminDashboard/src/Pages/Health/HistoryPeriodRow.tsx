import { getHistoryPeriodSentence } from "./FindingsHistoryData";
import IconProp from "Common/Types/Icon/IconProp";
import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthPeriodEnd,
  InstallationHealthHistoryPeriod,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  period: InstallationHealthHistoryPeriod;
  now: Date;
  /*
   * What the finding said at its worst, in the reader's words: its values
   * written their way (the card's getReaderValues).
   */
  words: string;
  // What else to say under it: the changes made shortly before it began.
  children?: ReactElement | undefined;
  dataTestId?: string | undefined;
}

/*
 * One period of a finding, from the Workers' record (#12786): its title,
 * when it was there and for how long, and what it said at its worst - in
 * the reader's language, its times in their zone and on their clock.
 *
 * A period that ended is drawn with a check, whatever its level: it is no
 * longer there. One still open keeps its level's mark, as the list at the
 * top of OneUptime Health draws it.
 */
const HistoryPeriodRow: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const finding: InstallationHealthFinding = props.period.worstFinding;
  const hasEnded: boolean = Boolean(
    getInstallationHealthPeriodEnd(props.period),
  );
  const isFix: boolean = props.period.level === InstallationHealthLevel.Fix;

  let icon: IconProp = IconProp.CheckCircle;
  let iconColor: string = "text-green-500";

  if (!hasEnded) {
    icon = isFix ? IconProp.CircleClose : IconProp.ExclaimationCircle;
    iconColor = isFix ? "text-red-500" : "text-amber-500";
  }

  return (
    <li
      className="flex items-start gap-3 px-4 py-3"
      data-testid={props.dataTestId}
      data-finding-key={props.period.findingKey}
      data-level={props.period.level}
    >
      <Icon
        icon={icon}
        size={SizeProp.Regular}
        className={`mt-0.5 h-5 w-5 flex-shrink-0 ${iconColor}`}
      />
      <div className="min-w-0 flex-1 space-y-1 break-words text-sm">
        <p
          className="font-semibold text-gray-900"
          data-testid="history-period-title"
        >
          {translator.translateTemplate(finding.title)}
        </p>
        <p className="text-xs text-gray-500" data-testid="history-period-when">
          {getHistoryPeriodSentence({
            period: props.period,
            now: props.now,
            translator: translator,
          })}
        </p>
        <p className="text-gray-700" data-testid="history-period-words">
          {props.words}
        </p>
        {props.children || <></>}
      </div>
    </li>
  );
};

export default HistoryPeriodRow;
