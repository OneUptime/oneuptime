import { DELETED_SERVICE } from "./ScrubRuleForm";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  rule: LogScrubRule | TraceScrubRule;
  // The deleted service it is for, once its name is read.
  deletedServiceName?: string | undefined;
}

/*
 * WHOSE LOGS OR SPANS A SCRUB RULE SCRUBS, IN ITS ROW (#10433): one
 * service's, or every service's, as the metric pipeline rules say it.
 *
 * A rule outlives the service it is for (#20395): it scrubs what still
 * arrives under the service's name, and is the rule of the service that is
 * added back. Until then its row says that the service is deleted, never
 * that the rule is for every service.
 */
const ScrubRuleScopeCell: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const getServiceName: () => string = (): string => {
    if (props.rule.service?.name) {
      return props.rule.service.name;
    }

    return props.rule.serviceId && props.deletedServiceName
      ? translator.translateTemplate("{{name}} (deleted)", {
          name: props.deletedServiceName,
        })
      : "";
  };

  const serviceName: string = getServiceName();

  if (serviceName) {
    return (
      <span className="inline-flex items-center text-sm font-medium text-gray-900">
        <span className="text-gray-500 me-1">
          {translator.translateText("Service:")}
        </span>
        {serviceName}
      </span>
    );
  }

  return (
    <span className="text-sm text-gray-500">
      {props.rule.serviceId
        ? translator.translateText(DELETED_SERVICE)
        : translator.translateText("Project-wide")}
    </span>
  );
};

export default ScrubRuleScopeCell;
