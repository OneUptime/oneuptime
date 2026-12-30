import React, { FunctionComponent, ReactElement } from "react";
import VMwareResource from "Common/Models/DatabaseModels/VMwareResource";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import {
  VMwareProblem,
  VMwareProblemReport,
  VMwareProblemSeverity,
  VMwareProblemType,
  readVMwareProblemReport,
} from "Common/Types/VMware/VMwareProblems";
import Card from "Common/UI/Components/Card/Card";
import { useCardRuledListClassName } from "Common/UI/Components/Card/CardSurface";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  SINCE_RULE_BEGAN,
  hasFreshVMwareReadings,
} from "../../../Pages/VMware/Utils/VMwareHealth";
import { ResourceAttentionSeverity } from "../../ResourcePart/ResourceAttention";
import {
  RESOURCE_ATTENTION_SEVERITY_CLASS_NAMES,
  getResourceAttentionSinceText,
} from "../../ResourcePart/ResourceAttentionRow";
import VMwareWaysToSeeProblems from "../VMwareWaysToSeeProblems";

/*
 * What vCenter itself reports on an ESXi host, a VM, a cluster or a
 * datastore, on its page (#21623): every alarm triggered on it and every
 * configuration issue, the worst first, with since when and whether somebody
 * acknowledged the alarm in vCenter. Needs attention above says why the part
 * needs a look in a word or two and leaves out what a rule of ours already
 * says; this is the whole list.
 *
 * Where the VMware agent collects the vCenter only their number is known:
 * the card says how many, and how to see which. Draws nothing where vCenter
 * reports none, or nothing is told.
 */

const TITLES: Record<
  VMwareProblemType,
  Record<VMwareProblemSeverity, string>
> = {
  [VMwareProblemType.Alarm]: {
    [VMwareProblemSeverity.Critical]: translationKey("Critical alarm"),
    [VMwareProblemSeverity.Warning]: translationKey("Warning alarm"),
  },
  [VMwareProblemType.ConfigurationIssue]: {
    [VMwareProblemSeverity.Critical]: translationKey(
      "Critical configuration issue",
    ),
    [VMwareProblemSeverity.Warning]: translationKey("Configuration issue"),
  },
};

const ACKNOWLEDGED: string = translationKey("Acknowledged in vCenter");

const CRITICAL_ALARMS: PluralTemplate = {
  one: translationKey("{{count}} critical alarm"),
  other: translationKey("{{count}} critical alarms"),
};
const WARNING_ALARMS: PluralTemplate = {
  one: translationKey("{{count}} warning alarm"),
  other: translationKey("{{count}} warning alarms"),
};

// Past the ones a row keeps: the counts are of all.
const MORE: PluralTemplate = {
  one: translationKey("+{{count}} more"),
  other: translationKey("+{{count}} more"),
};

const SEVERITIES: Record<VMwareProblemSeverity, ResourceAttentionSeverity> = {
  [VMwareProblemSeverity.Critical]: ResourceAttentionSeverity.Critical,
  [VMwareProblemSeverity.Warning]: ResourceAttentionSeverity.Warning,
};

export interface ComponentProps {
  row: VMwareResource | null;
  vcenterId: ObjectID;
  now: Date;
}

const VMwareProblemsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const listClassName: string = useCardRuledListClassName();

  const tx: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const report: VMwareProblemReport | null =
    props.row && hasFreshVMwareReadings(props.row, props.now)
      ? readVMwareProblemReport(props.row)
      : null;

  if (!report || report.criticalCount + report.warningCount === 0) {
    return <></>;
  }

  const unlistedCount: number = report.problems
    ? report.criticalCount + report.warningCount - report.problems.length
    : 0;

  const renderRow: (data: {
    key: string;
    severity: VMwareProblemSeverity;
    title: ReactElement | string;
    facts: Array<string>;
  }) => ReactElement = (data: {
    key: string;
    severity: VMwareProblemSeverity;
    title: ReactElement | string;
    facts: Array<string>;
  }): ReactElement => {
    return (
      <li
        key={data.key}
        className="flex items-start gap-3 px-5 py-3 md:px-6"
        data-testid="vmware-problem"
        data-severity={data.severity}
      >
        <div
          className={`mt-0.5 flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-md ring-1 ring-inset ${
            RESOURCE_ATTENTION_SEVERITY_CLASS_NAMES[SEVERITIES[data.severity]]
              .icon
          }`}
          aria-hidden="true"
        >
          <Icon icon={IconProp.Alert} className="h-3.5 w-3.5" />
        </div>
        <div className="min-w-0 flex-1">
          <p
            className="text-sm font-medium text-gray-900 [overflow-wrap:anywhere]"
            data-testid="vmware-problem-name"
          >
            {data.title}
          </p>
          {data.facts.length > 0 ? (
            <p
              className="mt-0.5 text-xs text-gray-500"
              data-testid="vmware-problem-facts"
            >
              {data.facts.map((fact: string, index: number): ReactElement => {
                return (
                  <React.Fragment key={fact}>
                    {index > 0 ? <InlineSeparator /> : null}
                    <span className="whitespace-nowrap">{fact}</span>
                  </React.Fragment>
                );
              })}
            </p>
          ) : (
            <></>
          )}
        </div>
      </li>
    );
  };

  const getFacts: (problem: VMwareProblem) => Array<string> = (
    problem: VMwareProblem,
  ): Array<string> => {
    const facts: Array<string> = [tx(TITLES[problem.type][problem.severity])];
    if (problem.startedAt) {
      facts.push(
        getResourceAttentionSinceText(
          translator,
          { at: problem.startedAt, template: SINCE_RULE_BEGAN },
          props.now,
        ),
      );
    }
    if (problem.isAcknowledged) {
      facts.push(tx(ACKNOWLEDGED));
    }
    return facts;
  };

  return (
    <div className="mb-6" data-testid="vmware-problems">
      <Card
        title="Problems in vCenter"
        description="What vCenter itself reports as wrong: triggered alarms and configuration issues, the worst first."
      >
        <ul className={listClassName}>
          {report.problems ? (
            <>
              {report.problems.map(
                (problem: VMwareProblem, index: number): ReactElement => {
                  return renderRow({
                    key: `${index}-${problem.name}`,
                    severity: problem.severity,
                    // As vCenter writes it, in its own direction.
                    title: <bdi>{problem.name}</bdi>,
                    facts: getFacts(problem),
                  });
                },
              )}
              {unlistedCount > 0 ? (
                <li
                  className="px-5 py-3 text-sm text-gray-600 md:px-6"
                  data-testid="vmware-problems-more"
                >
                  {translator.translatePlural(MORE, unlistedCount)}
                </li>
              ) : (
                <></>
              )}
            </>
          ) : (
            <>
              {report.criticalCount > 0 ? (
                renderRow({
                  key: "critical",
                  severity: VMwareProblemSeverity.Critical,
                  title: translator.translatePlural(
                    CRITICAL_ALARMS,
                    report.criticalCount,
                  ),
                  facts: [],
                })
              ) : (
                <></>
              )}
              {report.warningCount > 0 ? (
                renderRow({
                  key: "warning",
                  severity: VMwareProblemSeverity.Warning,
                  title: translator.translatePlural(
                    WARNING_ALARMS,
                    report.warningCount,
                  ),
                  facts: [],
                })
              ) : (
                <></>
              )}
              <li
                className="px-5 py-3 text-sm text-gray-600 md:px-6"
                data-testid="vmware-problems-ways"
              >
                {tx(
                  "The VMware agent reports how many alarms are triggered, not which.",
                )}{" "}
                <VMwareWaysToSeeProblems
                  vcenterId={props.vcenterId}
                  isProbe={false}
                  isUpToDate={true}
                  isToldToAgent={true}
                />
              </li>
            </>
          )}
        </ul>
      </Card>
    </div>
  );
};

export default VMwareProblemsCard;
