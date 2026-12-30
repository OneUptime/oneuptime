import { getIsolatedLine } from "Common/UI/Components/IsolatedText/IsolatedLine";
import { isNoValue } from "Common/UI/Components/Detail/EmptyValue";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { ReadingDirection } from "Common/Types/ReadingDirection";
import React, {
  CSSProperties,
  FunctionComponent,
  ReactElement,
  ReactNode,
} from "react";

/*
 * A WIDGET'S LINE OF WORDS SOMEONE WROTE, READ THE WAY THEY ARE WRITTEN.
 *
 * A widget's title, a list row's name, a container's image, a pod's
 * namespace: words someone typed, or a system named, in their language
 * whatever the board's. A line that ends in "..." where its box does is
 * cut at the end of the line, and on an Arabic or Persian board a line
 * ends at the left - where an English one starts: "checkout-api-production"
 * read "...api-production", and the names a list shows one under another
 * lost the start that tells them apart.
 *
 * Drawn here, such a line's box reads the way its words do when that is
 * not the board's way (Common's getIsolatedLine): an English name on an
 * Arabic board is cut at its own end ("checkout-api-pro..."), and kept on
 * the board's side - aligned to its end, which is the board's start, so a
 * short one still starts under its column's name; a title centred in its
 * tile stays centred. Words that read the board's way are drawn exactly as
 * they were: no dir, no class of their own. A cell that holds a figure or a
 * state (a count, a time, a status) is not drawn here: it is written for
 * its reader already.
 *
 * The board's way is its reader's language's, on a public dashboard too:
 * its page follows its visitor's language, and so do its widgets' words
 * (#22102).
 */

// The elements a widget draws such a line as.
export type DashboardWidgetLineTag = "div" | "span" | "p" | "h3" | "td";

export interface ComponentProps {
  /*
   * The words that decide which way the line reads. None - or only a dash,
   * a formatter's mark for nothing - and the line draws the quiet dash, read
   * out as "Not set" (#8262): a list's host or cluster it does not have, a
   * tile's detail.
   */
  text?: string | undefined;
  /*
   * What the line draws, when it is not just the words: a link around
   * them.
   */
  children?: ReactNode | undefined;
  // The box's classes; it keeps to one line, or to a few, as they say.
  className?: string | undefined;
  as?: DashboardWidgetLineTag | undefined;
  // Under the pointer: the words whole, for a line cut short.
  title?: string | undefined;
  dataTestId?: string | undefined;
  /*
   * The box's own measures, when a class cannot say them: a honeycomb
   * tile's label is as wide as its tile lets it be.
   */
  style?: CSSProperties | undefined;
}

const DashboardWidgetLine: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const language: string = useTranslator().language;
  const isEmpty: boolean =
    props.children === undefined && isNoValue(props.text);
  const line: { dir: ReadingDirection | undefined; className: string } =
    getIsolatedLine({
      text: isEmpty ? "" : props.text,
      pageLanguage: language,
      className: props.className,
    });
  const Tag: DashboardWidgetLineTag = props.as || "div";

  return (
    <Tag
      dir={line.dir}
      className={line.className || undefined}
      title={props.title}
      data-testid={props.dataTestId}
      style={props.style}
    >
      {isEmpty ? (
        <TableEmptyValue isSmall={true} />
      ) : props.children === undefined ? (
        props.text
      ) : (
        props.children
      )}
    </Tag>
  );
};

export default DashboardWidgetLine;
