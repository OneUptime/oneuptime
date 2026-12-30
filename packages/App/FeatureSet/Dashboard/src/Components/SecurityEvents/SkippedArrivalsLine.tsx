import OneUptimeDate from "Common/Types/Date";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  // When what the checks of a source did not read arrived; null when they read everything.
  skipped: { from: Date; to: Date } | null;
  className: string;
  dataTestId: string;
}

// That the checks of a source did not read everything that arrived, and when that was.
const SkippedArrivalsLine: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.skipped) {
    return <></>;
  }

  return (
    <p
      className={`rounded-lg bg-amber-50 text-amber-800 ${props.className}`}
      data-testid={props.dataTestId}
    >
      {translator.translateTemplate(
        "The checks did not read everything that arrived between {{from}} and {{to}}: OneUptime had fallen too far behind.",
        {
          from: OneUptimeDate.getDateAsLocalFormattedString(props.skipped.from),
          to: OneUptimeDate.getDateAsLocalFormattedString(props.skipped.to),
        },
      )}
    </p>
  );
};

export default SkippedArrivalsLine;
