import "./DayBars.css";
import { ThemedStyle } from "../../Utils/StatusColorStyle";
import useDevicePixelRatio from "../../Utils/UseDevicePixelRatio";
import React, { FunctionComponent, HTMLAttributes, ReactElement } from "react";

/*
 * A strip of day bars: one bar a day, the oldest first. DayBars.css lays the
 * bars out so that every one of them, and every gap, is the same whole number
 * of the screen's pixels at any width, zoom and screen (#14992).
 *
 * Each bar is a direct child of the strip, with DAY_BAR_CLASS_NAME among its
 * classes and getDayBarStyle(index) in its style:
 *
 *   <DayBars barCount={days.length} className="flex gap-[1px] sm:gap-[2px]">
 *     {days.map((day, index) => (
 *       <span
 *         key={index}
 *         className={`${DAY_BAR_CLASS_NAME} h-8 flex-1 min-w-0`}
 *         style={getDayBarStyle(index)}
 *       />
 *     ))}
 *   </DayBars>
 *
 * The flex and gap classes are the row a browser too old for DayBars.css
 * draws.
 */
export interface ComponentProps
  extends Omit<HTMLAttributes<HTMLDivElement>, "style"> {
  // How many bars the strip has.
  barCount: number;
  // The gap between two bars, unless it is 1px on a phone and 2px above.
  gapInPx?: number | undefined;
}

export const DAY_BAR_CLASS_NAME: string = "day-bar";

export const getDayBarStyle: (index: number) => ThemedStyle = (
  index: number,
): ThemedStyle => {
  return { "--day-bar-index": index.toString() };
};

const useBoxAttributes: (
  boxClassName: string,
  props: ComponentProps,
) => HTMLAttributes<HTMLDivElement> = (
  boxClassName: string,
  props: ComponentProps,
): HTMLAttributes<HTMLDivElement> => {
  const { barCount, gapInPx, className, ...attributes } = props;
  const devicePixelRatio: number = useDevicePixelRatio();

  const style: ThemedStyle = {
    "--day-bars-count": Math.max(barCount, 1).toString(),
    "--day-bars-pixel": `${1 / devicePixelRatio}px`,
    ...(gapInPx === undefined
      ? {}
      : { "--day-bars-gap-asked": `${gapInPx}px` }),
  };

  return {
    ...attributes,
    className: className ? `${boxClassName} ${className}` : boxClassName,
    style: style,
  };
};

/*
 * Left to right in every language, as time runs along every chart: a Persian
 * page lays its rows out from the right, and the strip would have put today at
 * the left, under its "90 days ago".
 */
const DayBars: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return <div dir="ltr" {...useBoxAttributes("day-bars", props)} />;
};

/*
 * A box around one or more strips and what goes with them - the resource's
 * name, its uptime, the dates - as wide as the bars are together, so that all
 * of it starts and ends where the bars do. Every strip in it has as many bars
 * and the same gap, and the box fills its parent.
 */
export const DayBarsColumn: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return <div {...useBoxAttributes("day-bars-column", props)} />;
};

export default DayBars;
