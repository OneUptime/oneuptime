/* eslint-disable @typescript-eslint/no-explicit-any */
import React from "react";
import {
  ChartColorValue,
  getColorClassName,
  getColorHex,
  isHexColorValue,
} from "./ChartColors";
import { cx } from "./Cx";
import {
  PreparedTooltipEntries,
  prepareTooltipEntries,
} from "./TooltipEntries";
import { Translator } from "../../../../Utils/TranslateTemplate";
import useTranslator from "../../../../Utils/UseTranslator";

export type ChartTooltipPayloadItem = {
  // eslint-disable-next-line react/no-unused-prop-types
  category: string;
  // eslint-disable-next-line react/no-unused-prop-types
  value: number;
  // eslint-disable-next-line react/no-unused-prop-types
  index: string;
  // eslint-disable-next-line react/no-unused-prop-types
  color: ChartColorValue;
  // eslint-disable-next-line react/no-unused-prop-types
  type?: string;
  // eslint-disable-next-line react/no-unused-prop-types
  payload: any;
};

export interface ChartTooltipProps {
  active: boolean | undefined;
  payload: ChartTooltipPayloadItem[];
  label: string;
  valueFormatter: (value: number) => string;
  /*
   * How a category's value is written when it is not as valueFormatter
   * writes it: a series on the chart's second axis, in that axis's unit
   * (SecondYAxis).
   */
  categoryValueFormatter?:
    | ((category: string) => (value: number) => string)
    | undefined;
  swatchShape?: "line" | "square" | undefined;
}

export type ChartTooltipCallbackProps = Pick<
  ChartTooltipProps,
  "active" | "payload" | "label"
>;

const ChartTooltip: React.FunctionComponent<ChartTooltipProps> = ({
  active,
  payload,
  label,
  valueFormatter,
  categoryValueFormatter,
  swatchShape = "line",
}: ChartTooltipProps): React.JSX.Element | null => {
  const translator: Translator = useTranslator();

  if (!active || !payload || !payload.length) {
    return null;
  }

  /*
   * Highest value at the hovered timestamp first, capped — on a grouped
   * chart (one series per host/pod), the spiking series must be the
   * first line of the tooltip, not buried at its alphabetical position.
   */
  const {
    entries: sortedPayload,
    overflowCount,
  }: PreparedTooltipEntries<ChartTooltipPayloadItem> =
    prepareTooltipEntries(payload);

  const swatchClassName: string =
    swatchShape === "square"
      ? "size-2 shrink-0 rounded-xs"
      : "h-[3px] w-3.5 shrink-0 rounded-full";

  return (
    <div
      data-testid="chart-tooltip"
      className={cx(
        "pointer-events-none max-w-xs sm:max-w-sm rounded-lg border text-sm shadow-lg ring-1 ring-black/5 backdrop-blur-sm",
        "border-gray-200",
        "bg-white/95",
      )}
    >
      <div className="border-b border-inherit px-3.5 py-2">
        <p className="truncate font-medium text-gray-900">{label}</p>
      </div>
      <div className="space-y-1 px-3.5 py-2">
        {sortedPayload.map(
          (
            { value, category, color }: ChartTooltipPayloadItem,
            index: number,
          ) => {
            return (
              <div
                key={`id-${index}`}
                className="flex items-center justify-between gap-4"
              >
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <span
                    aria-hidden="true"
                    className={cx(
                      swatchClassName,
                      getColorClassName(color, "bg"),
                    )}
                    style={
                      isHexColorValue(color)
                        ? { backgroundColor: getColorHex(color) }
                        : undefined
                    }
                  />
                  <p className="min-w-0 truncate text-gray-700">{category}</p>
                </div>
                <p className="shrink-0 whitespace-nowrap text-right font-medium tabular-nums text-gray-900">
                  {(categoryValueFormatter
                    ? categoryValueFormatter(category)
                    : valueFormatter)(value)}
                </p>
              </div>
            );
          },
        )}
        {overflowCount > 0 ? (
          <p className="pt-1 text-xs text-gray-500">
            {translator.translatePlural(
              {
                one: "+{{count}} more series — highest values shown",
                other: "+{{count}} more series — highest values shown",
              },
              overflowCount,
            )}
          </p>
        ) : null}
      </div>
    </div>
  );
};

export default ChartTooltip;
