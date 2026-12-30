import React, { FunctionComponent, ReactElement } from "react";
import { JSONObject } from "Common/Types/JSON";
import {
  ChartColorValue,
  getColorClassName,
  getColorHex,
  isHexColorValue,
} from "Common/UI/Components/Charts/ChartLibrary/Utils/ChartColors";
import { LEGEND_LINE_CLASS_NAME } from "Common/UI/Components/Charts/ChartGroup/ChartRoom";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  parseSeriesLabels,
  splitSeriesNameIntoSegments,
} from "../../Utils/MetricSeriesInvestigation";
import { getSeriesNameForReader } from "./SeriesNameForReader";
import { getUnsetText } from "../Dashboard/Components/DashboardWidgetFallbackWords";

/*
 * A CHART'S SERIES ON ONE LINE (issue #22008).
 *
 * Under a chart too short to draw its series' controls and a plot
 * (ChartRoom): a dot and a name for each, on a line that scrolls sideways
 * when they do not all fit. A press hides a series and shows it again, as a
 * press on its chip does in a taller chart.
 */
export const SERIES_LEGEND_LINE_TEST_ID: string = "metric-chart-legend-line";
export const SERIES_LEGEND_LINE_COUNT_TEST_ID: string =
  "metric-chart-legend-line-count";

export interface SeriesLegendEntry {
  // The series' name, as the chart's controls know it.
  seriesName: string;
  // As the line says it, and as it is whole, under the pointer.
  name: string;
  fullName: string;
  // None for a series that is not drawn.
  color: ChartColorValue | undefined;
  isHidden: boolean;
  // The value axis it is read on, on a chart with more than one.
  axisLabel: string | null;
}

export interface ComponentProps {
  entries: Array<SeriesLegendEntry>;
  onToggleSeries: (seriesName: string) => void;
  // How many series there are. The line says so when it names fewer.
  totalSeries: number;
  // Whether the server left data out, for having too many rows.
  isDataCut: boolean;
}

// The dot a series is told apart by, in its line's color: gray when hidden.
export const SeriesDot: FunctionComponent<{
  color: ChartColorValue | undefined;
}> = (props: { color: ChartColorValue | undefined }): ReactElement => {
  const isCustomColor: boolean =
    props.color !== undefined && isHexColorValue(props.color);

  return (
    <span
      aria-hidden="true"
      className={`h-2 w-2 shrink-0 rounded-full ${
        props.color === undefined
          ? "bg-gray-300"
          : isCustomColor
            ? ""
            : getColorClassName(props.color, "bg")
      }`}
      style={
        props.color !== undefined && isCustomColor
          ? { backgroundColor: getColorHex(props.color) }
          : undefined
      }
    />
  );
};

const BARE_NUMBER: RegExp = /^-?\d+(?:[.,]\d+)?$/;

/*
 * What the line calls a grouped series: its groups' values alone -
 * "checkout", "checkout, eu-west-1" - since every entry of a chart grouped
 * by service would otherwise start with the same "service.name=", and a
 * narrow widget would show nothing after it. A bare number says nothing by
 * itself, so "cpu=0" and "status=500" stay whole, and so does a name that
 * is no "key=value".
 */
export const getSeriesLegendName: (data: {
  seriesName: string;
  groupByKeys: Array<string>;
  translator: Translator;
}) => string = (data: {
  seriesName: string;
  groupByKeys: Array<string>;
  translator: Translator;
}): string => {
  const labels: JSONObject = parseSeriesLabels({
    seriesName: data.seriesName,
    groupByKeys: data.groupByKeys,
  });
  const values: Array<string> = Object.values(labels).map(String);
  const isEverySegmentALabel: boolean =
    values.length > 0 &&
    values.length ===
      splitSeriesNameIntoSegments(data.seriesName, data.groupByKeys).length;

  if (
    !isEverySegmentALabel ||
    values.some((value: string): boolean => {
      return BARE_NUMBER.test(value);
    })
  ) {
    return getSeriesNameForReader(data.seriesName, data.translator);
  }

  return values
    .map((value: string): string => {
      return value === "" ? getUnsetText(data.translator) : value;
    })
    .join(", ");
};

const SeriesLegendLine: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isEverySeriesNamed: boolean = props.entries.length >= props.totalSeries;

  return (
    <div
      className="flex items-center gap-2"
      data-testid={SERIES_LEGEND_LINE_TEST_ID}
    >
      <div className={`min-w-0 flex-1 ${LEGEND_LINE_CLASS_NAME}`}>
        {props.entries.map((entry: SeriesLegendEntry): ReactElement => {
          return (
            <button
              key={entry.seriesName}
              type="button"
              aria-pressed={!entry.isHidden}
              className={`inline-flex shrink-0 items-center gap-1.5 rounded text-xs leading-5 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 ${
                entry.isHidden
                  ? "text-gray-500 hover:text-gray-700"
                  : "text-gray-600 hover:text-gray-900"
              }`}
              title={translator.translateTemplate(
                entry.isHidden
                  ? "{{name}} — click to show"
                  : "{{name}} — click to hide",
                { name: entry.fullName },
              )}
              onClick={(): void => {
                props.onToggleSeries(entry.seriesName);
              }}
            >
              <SeriesDot color={entry.color} />
              <IsolatedText
                text={entry.name}
                className={`max-w-[160px] truncate ${
                  entry.isHidden ? "line-through" : ""
                }`}
              />
              {entry.axisLabel ? (
                <span className="text-gray-500">{entry.axisLabel}</span>
              ) : null}
            </button>
          );
        })}
      </div>
      {isEverySeriesNamed ? null : (
        <span
          className="shrink-0 whitespace-nowrap text-xs text-gray-500"
          data-testid={SERIES_LEGEND_LINE_COUNT_TEST_ID}
          title={translator.translateTemplate(
            "Showing top {{shown}} of {{total}} series",
            {
              shown: translator.formatNumber(props.entries.length),
              total: translator.formatNumber(props.totalSeries),
            },
          )}
        >
          {translator.translateTemplate("{{shown}} of {{total}}", {
            shown: translator.formatNumber(props.entries.length),
            total: translator.formatNumber(props.totalSeries),
          })}
        </span>
      )}
      {props.isDataCut ? (
        <InfoTooltip
          label="Series"
          text="Results truncated by server row limit — data may be incomplete."
          iconClassName="h-3.5 w-3.5 text-amber-500"
        />
      ) : null}
    </div>
  );
};

export default SeriesLegendLine;
