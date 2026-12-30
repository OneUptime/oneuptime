import IconProp from "Common/Types/Icon/IconProp";
import { ReadingDirection } from "Common/Types/ReadingDirection";
import { translationKey } from "Common/Types/Translator";
import Icon from "Common/UI/Components/Icon/Icon";
import {
  CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME,
  getTranslatedLineDirection,
} from "Common/UI/Utils/LineDirection";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useId,
  useState,
} from "react";

/*
 * WHAT A ROW OF "WHAT NEEDS ATTENTION" KEEPS BEHIND ONE CONTROL (#13560).
 *
 * A row reads as one sentence: what is wrong (InstallationHealthSummary's
 * FindingRow), or what the scheduled doctor did not check and why
 * (HostChecksGroup, #22232). Its fix and all else it knows wait behind one
 * control.
 */

/*
 * The control's words. Worth knowing (Info) needs no fixing, so its fold
 * says what to do instead.
 */
export const FINDING_ROW_COPY: {
  howToFix: string;
  whatToDo: string;
} = {
  howToFix: translationKey("How to fix"),
  whatToDo: translationKey("What to do"),
};

// The line under a row's sentence: what OneUptime does itself, then the control.
export const FINDING_CONTROLS_CLASS_NAME: string =
  "mt-2 flex flex-wrap items-center gap-x-4 gap-y-2";

export interface FindingFoldProps {
  // What the control says: one of FINDING_ROW_COPY.
  label: string;
  // The id of the words the row is about, for a reader that lists the buttons.
  describedBy: string;
  // What OneUptime does itself, where this server can: one step, so outside the fold.
  actions?: Array<ReactElement> | undefined;
  // Open from the start, where the fix is what the row is read for.
  isOpen?: boolean | undefined;
  children: ReactNode;
}

const FindingFold: FunctionComponent<FindingFoldProps> = (
  props: FindingFoldProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(props.isOpen === true);
  const foldId: string = useId();

  return (
    <>
      <div className={FINDING_CONTROLS_CLASS_NAME}>
        {props.actions}
        {/*
         * One control, the same words both ways: its arrow and aria-expanded
         * say which way it is.
         */}
        <button
          type="button"
          aria-expanded={isOpen}
          aria-controls={foldId}
          aria-describedby={props.describedBy}
          onClick={(): void => {
            setIsOpen(!isOpen);
          }}
          className="inline-flex items-center gap-1 rounded text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          data-testid="installation-health-finding-fold-toggle"
        >
          <Icon
            icon={isOpen ? IconProp.ChevronUp : IconProp.ChevronDown}
            className="h-4 w-4 flex-none"
          />
          {translator.translateTemplate(props.label)}
        </button>
      </div>
      {/*
       * Everything else the row says, nothing left out (#13560): still drawn
       * while folded, so its words are the reader's too. No display class
       * here: it would show what `hidden` folds.
       */}
      <div
        id={foldId}
        hidden={!isOpen}
        className="mt-2 space-y-1 border-s-2 border-gray-100 ps-3"
        data-testid="installation-health-finding-fold"
      >
        {props.children}
      </div>
    </>
  );
};

/*
 * A fix, in the reader's language, or in the English of the doctor that
 * gave it: that one reads from its own left on a page read from the right,
 * so its full stop and its command stay as they were written.
 */
export const FindingFix: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  const direction: ReadingDirection | undefined = getTranslatedLineDirection(
    props.text,
    useTranslator().language,
  );

  return (
    <p
      dir={direction}
      className={`text-gray-600${
        direction ? ` ${CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME}` : ""
      }`}
    >
      {props.text}
    </p>
  );
};

export default FindingFold;
