import { getHostCollectionWarnings } from "Common/Types/HostCollection/HostCollectionWarnings";
import {
  HostCollectionOptions,
  HostCollectionSummary,
} from "Common/Types/HostCollection/HostProbeCollection";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  // The line above the list, in English.
  title: string;
  summary: HostCollectionSummary | undefined;
  options: HostCollectionOptions | undefined;
  className?: string | undefined;
}

// What the probe could not read of a host and why, or nothing.
const HostCollectionWarningsList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const warnings: Array<string> = getHostCollectionWarnings({
    summary: props.summary,
    options: props.options,
    translator,
  });

  if (warnings.length === 0) {
    return <></>;
  }

  return (
    <div className={props.className} data-testid="host-collection-warnings">
      <div className="text-sm font-medium text-gray-900">
        {translator.translateText(props.title)}
      </div>
      <ul className="mt-1 list-disc space-y-1 pl-5 text-sm text-gray-700">
        {warnings.map((warning: string): ReactElement => {
          return (
            <li key={warning} className="break-words">
              {warning}
            </li>
          );
        })}
      </ul>
    </div>
  );
};

export default HostCollectionWarningsList;
