import React, { FunctionComponent, ReactElement } from "react";
import Color from "Common/Types/Color";
import { TableThresholdLevel } from "Common/Types/Dashboard/DashboardComponents/DashboardTableComponent";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
} from "Common/Types/Dashboard/DashboardValueMapping";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

/*
 * The words a mapping in force says: the ones someone wrote, as they wrote
 * them; for "no data" with only a color, the reader's words for that; and
 * none for a mapping that only colors the value.
 */
export const getValueMappingWords: (
  mapping: DashboardValueMapping,
  translator: Translator,
) => string | undefined = (
  mapping: DashboardValueMapping,
  translator: Translator,
): string | undefined => {
  if (mapping.text) {
    return mapping.text;
  }

  return mapping.match === DashboardValueMappingMatch.NoData
    ? translator.translateText("No data")
    : undefined;
};

export interface ComponentProps {
  mapping: DashboardValueMapping;
  // The value as its cell writes it, "101%"; none where there is none.
  valueText: string | undefined;
  // Whether the value stays beside its words.
  isValueShown: boolean;
  // The level the value has reached: its color, for a mapping without one.
  level?: TableThresholdLevel | null | undefined;
}

const LEVEL_TONES: Readonly<Record<TableThresholdLevel, PillTone>> = {
  [TableThresholdLevel.Warning]: PillTone.Warning,
  [TableThresholdLevel.Critical]: PillTone.Danger,
};

/*
 * A table's value that a mapping speaks for (issue #22006): the shared Pill
 * with its words, or with the value itself when the mapping only colors it.
 * One look for every mapped value of a column, so its cells read as a list
 * of states; the value, when it is kept, comes after it, so the numbers of a
 * column still line up at their end.
 *
 * The pill is in the size of the table's words, and takes no more height
 * than their line: a mapped row is no taller than the ones around it. As any
 * words of a table it is cut past 16rem (DashboardTableTextRoom), whole
 * under the pointer.
 */
const DashboardMappedValue: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const words: string | undefined = getValueMappingWords(
    props.mapping,
    translator,
  );

  return (
    <span className="inline-flex max-w-[16rem] items-center gap-1.5 align-middle">
      <Pill
        text={words ?? props.valueText ?? ""}
        isUserContent={true}
        color={props.mapping.color ? new Color(props.mapping.color) : undefined}
        tone={props.level ? LEVEL_TONES[props.level] : PillTone.Neutral}
        className="-my-1 min-w-0"
        style={{ fontSize: "12px" }}
      />
      {props.isValueShown && words !== undefined && props.valueText ? (
        <span className="max-w-[8rem] flex-none truncate font-normal text-gray-500">
          {props.valueText}
        </span>
      ) : (
        <></>
      )}
    </span>
  );
};

export default DashboardMappedValue;
