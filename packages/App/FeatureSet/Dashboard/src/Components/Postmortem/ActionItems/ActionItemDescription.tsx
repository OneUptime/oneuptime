import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import { readMarkdownAsPlainText } from "Common/Utils/Monitor/MonitorStatusReason";
import React, { FunctionComponent, ReactElement, useState } from "react";

// About two lines of a row.
const SHORT_DESCRIPTION_LENGTH: number = 160;

// What stands before the words of a line: a heading's, a quote's or a list's marks.
const LINE_MARKS: RegExp = /^\s*(?:(?:#{1,6}|>|[-*+]|\d{1,9}[.)])\s+)+/;

const IMAGE_START: RegExp = /!\[/g;

// A code block's fence, a rule, or the line under a table's headings.
const LINE_WITHOUT_WORDS: RegExp = /^\s*(?:(?:```|~~~).*|[-*_=|:\s]+)$/;

// The words of the first line that has any.
const getFirstWords: (description: string) => string = (
  description: string,
): string => {
  for (const line of description.split("\n")) {
    if (LINE_WITHOUT_WORDS.test(line)) {
      continue;
    }

    const words: string = readMarkdownAsPlainText(
      line.replace(LINE_MARKS, "").replace(IMAGE_START, "["),
    );

    if (words) {
      return words;
    }
  }

  return "";
};

export interface ComponentProps {
  // Markdown, as the Edit Action Item dialog takes it.
  description: string;
}

/*
 * What somebody wrote about an action item (#16785). A line of words is shown
 * as it is. Anything more is folded to its first words, so the list stays a
 * list, and Show more draws it as it was written.
 */
const ActionItemDescription: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [isOpen, setIsOpen] = useState<boolean>(false);

  const description: string = props.description.trim();
  const firstWords: string = getFirstWords(description);
  const isOneLine: boolean =
    firstWords === description &&
    description.length <= SHORT_DESCRIPTION_LENGTH;

  return (
    <div className="break-words text-xs text-gray-500">
      {isOpen && !isOneLine ? (
        <MarkdownViewer text={description} />
      ) : (
        <p className="line-clamp-2">
          <IsolatedText text={firstWords} />
        </p>
      )}
      {isOneLine ? (
        <></>
      ) : (
        <Button
          title={isOpen ? "Show less" : "Show more"}
          ariaExpanded={isOpen}
          buttonStyle={ButtonStyleType.SECONDARY_LINK}
          buttonSize={ButtonSize.ExtraSmall}
          onClick={() => {
            setIsOpen(!isOpen);
          }}
        />
      )}
    </div>
  );
};

export default ActionItemDescription;
