import AppLink from "../../AppLink/AppLink";
import {
  getRecordingRulesRoute,
  LOG_RECORDING_RULES,
  METRIC_RECORDING_RULES,
  RecordingRulesList,
  TRACE_RECORDING_RULES,
} from "./RecordingRulesRoute";
import LogRecordingRule from "Common/Models/DatabaseModels/LogRecordingRule";
import MetricRecordingRule from "Common/Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "Common/Models/DatabaseModels/TraceRecordingRule";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { getStoredOutputMetricName } from "Common/Types/Metrics/RecordingRuleOutputMetricName";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import IsolatedTextList from "Common/UI/Components/IsolatedText/IsolatedTextList";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  translatableTerm,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import React, { ReactElement, useRef, useState } from "react";

/*
 * RECORDING RULES THAT SHARE AN OUTPUT METRIC NAME (#18721), said above the
 * list of each.
 *
 * A name another rule of the project has is refused where a rule is saved
 * or switched on. Rules that shared one before keep running, and their
 * numbers mix in every chart of the metric, which no chart can say. So the
 * three Settings > Recording Rules pages say it: one line per metric, with
 * the rules that write it, whichever kind they are of. A rule of another
 * kind is a link to its own list, filtered to the metric.
 *
 * Only rules that are on: one that is off writes nothing. A reader who may
 * not read a kind is told nothing of its rules.
 */

export const SHARED_OUTPUT_METRIC_NAMES_TEST_ID: string =
  "shared-output-metric-names";

const SHARED_NAME_SENTENCE: string = translationKey(
  "Several recording rules write {{metric}}, so their numbers mix in every chart: {{rules}}. Give each one an output metric name of its own.",
);

const RULE_OF_KIND: string = translationKey("{{rule}} ({{kind}})");

type RecordingRule =
  | LogRecordingRule
  | MetricRecordingRule
  | TraceRecordingRule;

interface RecordingRuleKind {
  modelType: { new (): RecordingRule };
  list: RecordingRulesList;
}

const KINDS: ReadonlyArray<RecordingRuleKind> = [
  { modelType: MetricRecordingRule, list: METRIC_RECORDING_RULES },
  { modelType: LogRecordingRule, list: LOG_RECORDING_RULES },
  { modelType: TraceRecordingRule, list: TRACE_RECORDING_RULES },
];

interface RuleOfKind {
  kind: RecordingRuleKind;
  rule: RecordingRule;
}

export interface SharedOutputMetricNames {
  // What to say above the list; nothing while every rule has a name of its own.
  notice: ReactElement;
  // Reads the rules of the three kinds: whenever the list has read its own.
  readRules: () => void;
}

const readKind: (
  kind: RecordingRuleKind,
  projectId: ObjectID,
) => Promise<Array<RuleOfKind>> = async (
  kind: RecordingRuleKind,
  projectId: ObjectID,
): Promise<Array<RuleOfKind>> => {
  try {
    const result: ListResult<RecordingRule> =
      await ModelAPI.getList<RecordingRule>({
        modelType: kind.modelType,
        query: { projectId, isEnabled: true },
        select: { _id: true, name: true, outputMetricName: true },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        sort: { name: SortOrder.Ascending },
      });

    return result.data.map((rule: RecordingRule): RuleOfKind => {
      return { kind, rule };
    });
  } catch {
    // A reader who may not read this kind is told nothing of its rules.
    return [];
  }
};

// The metrics more than one rule writes, one of them a rule of `list`.
const getSharedNames: (
  rules: ReadonlyArray<RuleOfKind>,
  list: RecordingRulesList,
) => Array<[string, Array<RuleOfKind>]> = (
  rules: ReadonlyArray<RuleOfKind>,
  list: RecordingRulesList,
): Array<[string, Array<RuleOfKind>]> => {
  const byMetric: Map<string, Array<RuleOfKind>> = new Map();

  for (const entry of rules) {
    const metric: string = getStoredOutputMetricName(
      entry.rule.outputMetricName,
    );

    byMetric.set(metric, [...(byMetric.get(metric) || []), entry]);
  }

  return Array.from(byMetric).filter(
    ([metric, writers]: [string, Array<RuleOfKind>]): boolean => {
      return (
        Boolean(metric) &&
        writers.length > 1 &&
        writers.some((entry: RuleOfKind): boolean => {
          return entry.kind.list === list;
        })
      );
    },
  );
};

const useSharedOutputMetricNames: (
  list: RecordingRulesList,
) => SharedOutputMetricNames = (
  list: RecordingRulesList,
): SharedOutputMetricNames => {
  const [rules, setRules] = useState<Array<RuleOfKind>>([]);
  const lastRead: React.MutableRefObject<number> = useRef<number>(0);

  const readRules: () => void = (): void => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    lastRead.current += 1;

    const thisRead: number = lastRead.current;

    void Promise.all(
      KINDS.map((kind: RecordingRuleKind): Promise<Array<RuleOfKind>> => {
        return readKind(kind, projectId);
      }),
    ).then((read: Array<Array<RuleOfKind>>): void => {
      if (thisRead === lastRead.current) {
        setRules(read.flat());
      }
    });
  };

  const drawRule: (entry: RuleOfKind, metric: string) => ReactElement = (
    entry: RuleOfKind,
    metric: string,
  ): ReactElement => {
    const name: ReactElement = <IsolatedText text={entry.rule.name || ""} />;

    return (
      <TranslatedSentence
        template={RULE_OF_KIND}
        slots={{
          rule:
            entry.kind.list === list ? (
              name
            ) : (
              <AppLink
                to={getRecordingRulesRoute(entry.kind.list, metric)}
                className="font-medium underline"
              >
                {name}
              </AppLink>
            ),
        }}
        values={{
          kind: translatableTerm(
            new entry.kind.modelType().singularName || "",
            {
              inSentence: true,
            },
          ),
        }}
      />
    );
  };

  const sharedNames: Array<[string, Array<RuleOfKind>]> = getSharedNames(
    rules,
    list,
  );

  if (sharedNames.length === 0) {
    return { notice: <></>, readRules };
  }

  return {
    readRules,
    notice: (
      <Alert
        type={AlertType.WARNING}
        dataTestId={SHARED_OUTPUT_METRIC_NAMES_TEST_ID}
        className="mb-5"
        title={
          <div className="space-y-1">
            {sharedNames.map(
              ([metric, writers]: [
                string,
                Array<RuleOfKind>,
              ]): ReactElement => {
                return (
                  <p key={metric}>
                    <TranslatedSentence
                      template={SHARED_NAME_SENTENCE}
                      slots={{
                        metric: <code className="font-mono">{metric}</code>,
                        rules: (
                          <IsolatedTextList
                            texts={writers.map(
                              (entry: RuleOfKind): ReactElement => {
                                return drawRule(entry, metric);
                              },
                            )}
                          />
                        ),
                      }}
                    />
                  </p>
                );
              },
            )}
          </div>
        }
      />
    ),
  };
};

export default useSharedOutputMetricNames;
