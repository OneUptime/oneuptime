import {
  SetupHealthSentenceValues,
  getSetupHealthSentenceValues,
} from "./SetupHealthWords";
import { SetupHealthFinding } from "Common/Types/SetupHealth/SetupHealth";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";

/*
 * A finding's sentence in the reader's language, the project's names in
 * bold. Only the names the sentence holds are drawn apart: a name it does
 * not hold would leave the sentence unable to draw whole.
 *
 * A file of its own, beside the rest of a finding (SetupHealthFindingParts):
 * Home says a finding under a step and nothing more of it (WelcomeStepGap),
 * and who may dismiss one is read from some thirty models
 * (SetupHealthDismissalGate), 25 KB as a browser is sent them (#22229).
 */
const FindingSentence: FunctionComponent<{
  finding: SetupHealthFinding;
}> = (props: { finding: SetupHealthFinding }): ReactElement => {
  const sentence: SetupHealthSentenceValues = getSetupHealthSentenceValues(
    props.finding,
  );
  const slots: Record<string, ReactNode> = {};
  const values: SetupHealthSentenceValues["values"] = { ...sentence.values };

  for (const [key, name] of Object.entries(sentence.names)) {
    if (props.finding.words.includes(`{{${key}}}`)) {
      slots[key] = (
        <span
          className="font-semibold text-gray-900"
          data-testid="setup-health-name"
        >
          {name}
        </span>
      );
    } else {
      values[key] = name;
    }
  }

  return (
    <TranslatedSentence
      template={props.finding.words}
      slots={slots}
      values={values}
    />
  );
};

export default FindingSentence;
