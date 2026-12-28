import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Said above a state or status change's log (View Logs) when the check it
 * kept was cut, so the reader knows the JSON below is not the whole check:
 * cut to its size limit (StoredCheckEvidence, #9189), or trimmed to its
 * summary once it was kept in full long enough (#12203, AgedStoredChecks).
 */
export const TRIMMED_TO_FIT_TEXT: string = translationKey(
  "This check was too large to keep in full, so it was trimmed.",
);

export const TRIMMED_FOR_AGE_TEXT: string = translationKey(
  "Only this check's summary is kept, as checks are kept in full for a limited time.",
);

export interface ComponentProps {
  isTrimmed: boolean;
  // Trimmed to its summary for its age, not cut to fit.
  isTrimmedForAge?: boolean | undefined;
}

const TrimmedLogNote: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.isTrimmed) {
    return <></>;
  }

  const text: string = props.isTrimmedForAge
    ? TRIMMED_FOR_AGE_TEXT
    : TRIMMED_TO_FIT_TEXT;

  return (
    <p data-testid="trimmed-log-note" className="mb-3 text-sm text-gray-500">
      {translator.translateText(text)}
    </p>
  );
};

export default TrimmedLogNote;
