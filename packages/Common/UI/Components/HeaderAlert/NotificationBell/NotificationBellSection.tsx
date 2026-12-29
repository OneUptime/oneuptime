import React, { ReactElement, ReactNode } from "react";
import { HeaderAlertType } from "../HeaderAlert";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";

export interface ComponentProps {
  title: string;
  alertType: HeaderAlertType;
  children: ReactNode;
}

const NotificationBellSection: (props: ComponentProps) => ReactElement = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  let textColor: string = "text-indigo-600";

  // Each at least 4.5:1 on the panel's white: a heading is small text.
  switch (props.alertType) {
    case HeaderAlertType.SUCCESS:
      textColor = "text-emerald-700";
      break;
    case HeaderAlertType.ERROR:
      textColor = "text-red-600";
      break;
    case HeaderAlertType.WARNING:
      textColor = "text-amber-700";
      break;
    case HeaderAlertType.INFO:
      textColor = "text-gray-500";
      break;
  }

  return (
    <div className="py-2">
      <div
        data-testid="notification-bell-section-title"
        className={`px-3 py-1 text-xs font-semibold uppercase ${textColor}`}
      >
        {translator.translateText(props.title)}
      </div>
      <div className="space-y-2 px-3 py-1">{props.children}</div>
    </div>
  );
};

export default NotificationBellSection;
