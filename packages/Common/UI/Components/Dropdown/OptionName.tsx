import { getIsolatedLine } from "../IsolatedText/IsolatedLine";
import { showFullValueWhenCutShort } from "../Table/FullValueTitle";
import useTranslator from "../../Utils/UseTranslator";
import { ReadingDirection } from "../../../Types/ReadingDirection";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * THE NAME OF SOMETHING TO PICK, IN AN OPEN LIST: WHOLE (#14304).
 *
 * Names are built from parts, and what tells two of them apart comes last:
 * "Alpha Service - Team X - Primary" and "... - Secondary". Cut short to one
 * line both read "Alpha Service - Team X -...", and the whole of it under
 * the pointer is no help on a phone or at a keyboard. So a name goes on to
 * the next line, between its words, and inside a word only where the word
 * alone is wider than the list.
 *
 * Four lines hold the longest name a record can have (100 characters), on
 * the narrowest list. What can be longer, an incident's title, ends in "..."
 * after them, the whole of it under the pointer.
 *
 * It reads the way its words are written (IsolatedLine) and starts where the
 * page's lines do: in a flex row, its holder is what grows, not the name.
 */
export const OPTION_NAME_CLASS_NAME: string =
  "line-clamp-4 min-w-0 whitespace-normal [overflow-wrap:anywhere]";

export interface ComponentProps {
  text: string;
  className?: string | undefined;
  dataTestId?: string | undefined;
}

const OptionName: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const line: { dir: ReadingDirection | undefined; className: string } =
    getIsolatedLine({
      text: props.text,
      pageLanguage: useTranslator().language,
      className: props.className
        ? `${OPTION_NAME_CLASS_NAME} ${props.className}`
        : OPTION_NAME_CLASS_NAME,
    });

  return (
    <span
      dir={line.dir}
      className={line.className}
      onMouseEnter={showFullValueWhenCutShort}
      data-testid={props.dataTestId}
    >
      {props.text}
    </span>
  );
};

export default OptionName;
