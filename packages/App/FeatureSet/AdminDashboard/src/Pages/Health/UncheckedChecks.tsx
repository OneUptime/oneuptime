import FindingFold, { FINDING_ROW_COPY, FindingFix } from "./FindingFold";
import IconProp from "Common/Types/Icon/IconProp";
import HostChecksUtil, {
  InstallationHealthSkippedCheck,
} from "Common/Types/InstallationHealth/HostChecks";
import {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthPlural,
  InstallationHealthUnchecked,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  composedValue,
  formatList,
  PluralTemplate,
  TemplateValues,
  translationKey,
} from "Common/Types/Translator";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useId,
} from "react";

/*
 * THE CHECKS THAT COULD NOT RUN, ON "WHAT NEEDS ATTENTION" (#12759).
 *
 * A check whose own read failed is a finding of its own, worth a look. The
 * rest - left out because a datastore they need does not answer, or
 * because Valkey did not list its connections - are listed after the
 * findings, a row for each reason, naming its checks. With nothing found
 * and a check that could not run, the card never says everything looks
 * right: it says how many checks ran, and how many could not.
 *
 * The checks the scheduled doctor could not make (#22232) count as those
 * do, and are listed under the doctor's view (HostChecksGroup), a row each.
 */

export const UNCHECKED_COPY: { summary: PluralTemplate } = {
  summary: {
    one: translationKey(
      "Nothing wrong found in {{checked}} of {{total}} checks; {{count}} could not run.",
    ),
    other: translationKey(
      "Nothing wrong found in {{checked}} of {{total}} checks; {{count}} could not run.",
    ),
  },
};

// The checks that could not run and are no finding of their own.
export const getUncheckedWithoutFinding: (
  answer: InstallationHealthAnswer,
) => Array<InstallationHealthUnchecked> = (
  answer: InstallationHealthAnswer,
): Array<InstallationHealthUnchecked> => {
  const findingIds: Array<string> = answer.findings.map(
    (finding: InstallationHealthFinding): string => {
      return finding.id;
    },
  );

  return (answer.unchecked || []).filter(
    (entry: InstallationHealthUnchecked): boolean => {
      return !findingIds.includes(
        `${InstallationHealthFindingId.Unchecked}-${entry.check}`,
      );
    },
  );
};

// The checks that could not run for the same reason, together, in the answer's order.
export const groupUnchecked: (
  entries: Array<InstallationHealthUnchecked>,
) => Array<Array<InstallationHealthUnchecked>> = (
  entries: Array<InstallationHealthUnchecked>,
): Array<Array<InstallationHealthUnchecked>> => {
  const groups: Array<Array<InstallationHealthUnchecked>> = [];

  for (const entry of entries) {
    const group: Array<InstallationHealthUnchecked> | undefined = groups.find(
      (other: Array<InstallationHealthUnchecked>): boolean => {
        return other[0]!.sentence === entry.sentence;
      },
    );

    if (group) {
      group.push(entry);
    } else {
      groups.push([entry]);
    }
  }

  return groups;
};

// How many checks could not run: the server's own, and the scheduled doctors' (#22232).
export const countUnchecked: (answer: InstallationHealthAnswer) => number = (
  answer: InstallationHealthAnswer,
): number => {
  return (
    (answer.unchecked || []).length +
    HostChecksUtil.countSkippedChecks(answer.hostChecks || [])
  );
};

/*
 * In place of "Everything looks right.": how many checks ran and found
 * nothing, of how many, and how many could not run. The verdict's headline,
 * in an amber band whose disc is its icon (#13559).
 */
export const UncheckedSummary: FunctionComponent<{
  answer: InstallationHealthAnswer;
}> = (props: { answer: InstallationHealthAnswer }): ReactElement => {
  const translator: Translator = useTranslator();
  const uncheckedCount: number = countUnchecked(props.answer);
  const checkedCount: number = props.answer.checked.length;

  return (
    <span data-testid="installation-health-unchecked-summary">
      {translator.translatePlural(UNCHECKED_COPY.summary, uncheckedCount, {
        checked: translator.formatNumber(checkedCount),
        total: translator.formatNumber(checkedCount + uncheckedCount),
      })}
    </span>
  );
};

/*
 * Why, as its reader reads it: a count in their language's plural - "no
 * answer within 6 seconds" (#12760) - and every other value as the server
 * wrote it.
 */
export const getUncheckedReaderValues: (
  entry: InstallationHealthUnchecked,
) => TemplateValues = (entry: InstallationHealthUnchecked): TemplateValues => {
  const values: TemplateValues = { ...entry.values };

  for (const [key, plural] of Object.entries(entry.plurals || {})) {
    const count: InstallationHealthPlural = plural;

    values[key] = composedValue((sentence: Translator): string => {
      return sentence.translatePlural(
        { one: count.one, other: count.other },
        count.count,
      );
    });
  }

  return values;
};

// A row of the card's lists for what could not be checked: calm, and marked as no finding is.
const UncheckedItem: FunctionComponent<{
  dataTestId: string;
  children: ReactNode;
}> = (props: { dataTestId: string; children: ReactNode }): ReactElement => {
  return (
    <li
      className="flex items-start gap-3 px-4 py-3"
      data-testid={props.dataTestId}
    >
      <Icon
        icon={IconProp.Info}
        size={SizeProp.Regular}
        className="mt-0.5 h-5 w-5 flex-shrink-0 text-gray-400"
      />
      <div className="min-w-0 flex-1 break-words text-sm">{props.children}</div>
    </li>
  );
};

// A row of checks that could not run for one reason: their names, then why.
export const UncheckedRow: FunctionComponent<{
  entries: Array<InstallationHealthUnchecked>;
}> = (props: { entries: Array<InstallationHealthUnchecked> }): ReactElement => {
  const translator: Translator = useTranslator();
  const first: InstallationHealthUnchecked = props.entries[0]!;

  return (
    <UncheckedItem dataTestId={`installation-health-unchecked-${first.check}`}>
      <p
        className="font-semibold text-gray-900"
        data-testid="installation-health-unchecked-title"
      >
        {formatList(
          props.entries.map((entry: InstallationHealthUnchecked): string => {
            return translator.translateTemplate(entry.title);
          }),
          translator,
        )}
      </p>
      <p
        className="mt-1 text-gray-700"
        data-testid="installation-health-unchecked-words"
      >
        {translator.translateTemplate(
          first.words,
          getUncheckedReaderValues(first),
        )}
      </p>
    </UncheckedItem>
  );
};

/*
 * A row of a check the scheduled doctor could not make (#22232): what was
 * not checked and why, in the report's own sentence, and how to let it run
 * behind the control a finding's fix waits behind. The report is written in
 * English, so on a page read from the right its words keep their own
 * direction. A report without the sentence leaves the check's name.
 */
export const SkippedCheckRow: FunctionComponent<{
  check: InstallationHealthSkippedCheck;
}> = (props: { check: InstallationHealthSkippedCheck }): ReactElement => {
  const wordsId: string = useId();

  return (
    <UncheckedItem dataTestId="installation-health-host-check-skipped">
      <div id={wordsId}>
        <IsolatedLine
          as="p"
          className="break-words text-gray-700"
          text={props.check.title || props.check.name}
          dataTestId="installation-health-host-check-skipped-words"
        />
      </div>
      {props.check.fix ? (
        <FindingFold label={FINDING_ROW_COPY.howToFix} describedBy={wordsId}>
          <FindingFix text={props.check.fix} />
        </FindingFold>
      ) : (
        <></>
      )}
    </UncheckedItem>
  );
};

// The rows of the checks that could not run and are no finding of their own.
export const UncheckedRows: FunctionComponent<{
  answer: InstallationHealthAnswer;
}> = (props: { answer: InstallationHealthAnswer }): ReactElement => {
  return (
    <>
      {groupUnchecked(getUncheckedWithoutFinding(props.answer)).map(
        (entries: Array<InstallationHealthUnchecked>): ReactElement => {
          return <UncheckedRow key={entries[0]!.check} entries={entries} />;
        },
      )}
    </>
  );
};
