import {
  REMINDER_TARGET_TITLES,
  readReminderTarget,
} from "../../Utils/Form/EventRuleForm";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  value: unknown;
}

const ReminderTargetText: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const title: string = REMINDER_TARGET_TITLES[readReminderTarget(props.value)];

  return <span>{translator.translateText(title) || title}</span>;
};

export default ReminderTargetText;
