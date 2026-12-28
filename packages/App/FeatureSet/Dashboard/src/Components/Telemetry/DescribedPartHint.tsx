import React, { FunctionComponent, ReactElement } from "react";
import OneUptimeDate from "Common/Types/Date";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import HintChip from "../Metrics/HintChip";

export interface ComponentProps {
  // Null where the whole time range is described.
  describedSince: Date | null;
}

/*
 * Which part of the time range an Insights tab describes, where the range is
 * too large to read whole.
 */
const DescribedPartHint: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.describedSince) {
    return <></>;
  }

  return (
    <div className="mt-2">
      <HintChip>
        {translator.translateTemplate(
          "This time range holds too much to count at once. The page shows what was sent since {{time}}.",
          {
            time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
              props.describedSince,
            ),
          },
        )}
      </HintChip>
    </div>
  );
};

export default DescribedPartHint;
