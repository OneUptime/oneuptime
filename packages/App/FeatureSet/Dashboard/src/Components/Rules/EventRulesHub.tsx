import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import { DropdownChange } from "Common/UI/Components/Dropdown/DropdownChange";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Input from "Common/UI/Components/Input/Input";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  readRuleSimulatorMonitor,
  RulesHubMonitorOption,
} from "./RuleSimulatorMonitor";
import {
  getRuleStages,
  SimulatedEventInput,
  SimulatedEventKind,
  SimulatedRuleItem,
  SimulatedRuleResult,
  SimulatedRuleStageKey,
  SimulatedRuleStatus,
  SimulatedStageDefinition,
  SimulatedStageResult,
  simulateEventRules,
  SimulationResult,
} from "../../Utils/Rules/EventRuleSimulator";

export interface RulesHubSimpleOption {
  id: string;
  name: string;
}

export interface AlertSuppressionCounts {
  activeMaintenanceCount: number;
  activeGroupingRulesCount: number;
  monitorsRoute: Route;
  maintenanceRoute: Route;
  groupingRulesRoute: Route;
}

export interface ComponentProps {
  eventKind: SimulatedEventKind;
  isLoading: boolean;
  error?: string | undefined;
  onRefresh: () => void;
  rulesByStage: Partial<
    Record<SimulatedRuleStageKey, Array<SimulatedRuleItem>>
  >;
  stageRoutes: Partial<Record<SimulatedRuleStageKey, Route>>;
  auditLogsRoute: Route;
  /*
   * The kind's severities, for the simulator's Severity picker: asked for
   * the first time the simulator is opened, never with the hub (#12434).
   * Its Monitor and Labels pickers search the server as they are opened.
   */
  loadSimulatorSeverities: () => Promise<Array<RulesHubSimpleOption>>;
  suppression?: AlertSuppressionCounts | undefined;
}

// The tab whose first opening reads the simulator's severities.
const SIMULATOR_TAB_NAME: string = "Rule Simulator";

// A pick's ids, as the entity dropdown hands them.
function readPickedIds(
  value: DropdownValue | Array<DropdownValue> | null,
): Array<string> {
  const values: Array<DropdownValue> = Array.isArray(value)
    ? value
    : value === null
      ? []
      : [value];

  return values
    .map((item: DropdownValue): string => {
      return String(item);
    })
    .filter((id: string): boolean => {
      return id.length > 0;
    });
}

function getRuleStatusBadge(status: SimulatedRuleStatus): {
  text: string;
  tone: PillTone;
} {
  switch (status) {
    case "matched":
      return { text: "Matched", tone: PillTone.Success };
    case "matched-skipped":
      return { text: "First match won", tone: PillTone.Warning };
    case "disabled":
      return { text: "Disabled", tone: PillTone.Paused };
    default:
      return { text: "Not matched", tone: PillTone.Neutral };
  }
}

const EventRulesHub: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const tx: (text: string) => string = (text: string): string => {
    return (translator.translateText(text) as string) || text;
  };

  const stages: ReadonlyArray<SimulatedStageDefinition> = useMemo(() => {
    return getRuleStages(props.eventKind);
  }, [props.eventKind]);

  const [sampleTitle, setSampleTitle] = useState<string>("");
  const [sampleDescription, setSampleDescription] = useState<string>("");
  const [sampleSeverityId, setSampleSeverityId] = useState<string | undefined>(
    undefined,
  );
  const [sampleMonitorId, setSampleMonitorId] = useState<string | undefined>(
    undefined,
  );
  // The picked monitor as its picker drew it, and as read for the rules.
  const [sampleMonitorOption, setSampleMonitorOption] = useState<
    DropdownOption | undefined
  >(undefined);
  const [selectedMonitor, setSelectedMonitor] = useState<
    RulesHubMonitorOption | undefined
  >(undefined);
  const [isReadingMonitor, setIsReadingMonitor] = useState<boolean>(false);
  const monitorPickRef: MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(undefined);
  const [sampleLabelIds, setSampleLabelIds] = useState<Array<string>>([]);
  const [sampleLabelOptions, setSampleLabelOptions] = useState<
    Array<DropdownOption>
  >([]);
  const [hasSimulated, setHasSimulated] = useState<boolean>(false);
  const [hasOpenedSimulator, setHasOpenedSimulator] = useState<boolean>(false);
  const [severities, setSeverities] = useState<Array<RulesHubSimpleOption>>([]);

  /*
   * The severities, once the simulator is first opened. A read that fails
   * leaves the picker empty, as the hub's read of them did.
   */
  useEffect(() => {
    if (!hasOpenedSimulator) {
      return;
    }

    let isCurrent: boolean = true;

    props
      .loadSimulatorSeverities()
      .then((loaded: Array<RulesHubSimpleOption>) => {
        if (isCurrent) {
          setSeverities(loaded);
        }
      })
      .catch(() => {
        // The picker stays empty; the rest of the simulator works.
      });

    return () => {
      isCurrent = false;
    };
  }, [hasOpenedSimulator]);

  // The picked monitor, read with what the rules match on (its labels too).
  const pickMonitor: (
    id: string | undefined,
    option?: DropdownOption,
  ) => void = (id: string | undefined, option?: DropdownOption): void => {
    monitorPickRef.current = id;
    setSampleMonitorId(id);
    setSampleMonitorOption(option);
    setSelectedMonitor(undefined);

    if (!id) {
      setIsReadingMonitor(false);
      return;
    }

    setIsReadingMonitor(true);

    readRuleSimulatorMonitor(id)
      .then((monitor: RulesHubMonitorOption | null) => {
        if (monitorPickRef.current === id) {
          setSelectedMonitor(monitor || undefined);
        }
      })
      .catch(() => {
        // Simulated by its id and name alone, as picked.
      })
      .finally(() => {
        if (monitorPickRef.current === id) {
          setIsReadingMonitor(false);
        }
      });
  };

  const selectedSeverity: RulesHubSimpleOption | undefined = useMemo(() => {
    if (!sampleSeverityId) {
      return undefined;
    }

    return severities.find((severity: RulesHubSimpleOption): boolean => {
      return severity.id === sampleSeverityId;
    });
  }, [severities, sampleSeverityId]);

  const simulatedInput: SimulatedEventInput = useMemo(() => {
    return {
      title: sampleTitle,
      description: sampleDescription,
      severityId: sampleSeverityId,
      severityName: selectedSeverity?.name,
      monitorId: sampleMonitorId,
      monitorName: selectedMonitor?.name ?? sampleMonitorOption?.label,
      monitorDescription: selectedMonitor?.description,
      monitorType: selectedMonitor?.monitorType,
      monitorLabelIds: selectedMonitor?.labelIds || [],
      labelIds: sampleLabelIds,
    };
  }, [
    sampleTitle,
    sampleDescription,
    sampleSeverityId,
    selectedSeverity?.name,
    sampleMonitorId,
    sampleMonitorOption,
    selectedMonitor,
    sampleLabelIds,
  ]);

  const simulation: SimulationResult | null = useMemo(() => {
    if (!hasSimulated) {
      return null;
    }

    return simulateEventRules({
      eventKind: props.eventKind,
      input: simulatedInput,
      rulesByStage: props.rulesByStage,
    });
  }, [hasSimulated, props.eventKind, simulatedInput, props.rulesByStage]);

  const totalRulesCount: number = useMemo(() => {
    return stages.reduce(
      (sum: number, stage: SimulatedStageDefinition): number => {
        return sum + (props.rulesByStage[stage.key]?.length || 0);
      },
      0,
    );
  }, [stages, props.rulesByStage]);

  const enabledRulesCount: number = useMemo(() => {
    return stages.reduce(
      (sum: number, stage: SimulatedStageDefinition): number => {
        const list: Array<SimulatedRuleItem> =
          props.rulesByStage[stage.key] || [];
        return (
          sum +
          list.filter((rule: SimulatedRuleItem): boolean => {
            return rule.isEnabled;
          }).length
        );
      },
      0,
    );
  }, [stages, props.rulesByStage]);

  const severityOptions: Array<DropdownOption> = useMemo(() => {
    return severities.map((severity: RulesHubSimpleOption): DropdownOption => {
      return {
        value: severity.id,
        label: severity.name,
        isUserContent: true,
      };
    });
  }, [severities]);

  if (props.isLoading) {
    return <CardListSkeleton count={4} lines={2} />;
  }

  if (props.error) {
    return (
      <ErrorMessage message={props.error} onRefreshClick={props.onRefresh} />
    );
  }

  const isIncident: boolean = props.eventKind === "incident";

  const executionOrderContent: ReactElement = (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3 text-sm text-gray-700">
        <div>
          <span className="font-medium text-gray-900">
            {isIncident
              ? tx("Incident automation pipeline")
              : tx("Alert automation pipeline")}
          </span>
          <span className="mx-2 text-gray-500">
            <InlineSeparator markOnly={true} />
          </span>
          <span className="text-gray-600">
            {translator.translateTemplate(
              "{{enabled}} enabled of {{total}} total rules across {{stages}} stages",
              {
                enabled: translator.formatNumber(enabledRulesCount),
                total: translator.formatNumber(totalRulesCount),
                stages: translator.formatNumber(stages.length),
              },
            )}
          </span>
        </div>
        <div className="flex items-center gap-2">
          <Button
            title="Audit Logs"
            icon={IconProp.ClipboardDocumentList}
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            onClick={() => {
              Navigation.navigate(props.auditLogsRoute);
            }}
          />
          <Button
            title="Refresh"
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            onClick={props.onRefresh}
          />
        </div>
      </div>

      <ol className="space-y-3" data-testid="rules-execution-order-list">
        {stages.map((stage: SimulatedStageDefinition): ReactElement => {
          const rules: Array<SimulatedRuleItem> =
            props.rulesByStage[stage.key] || [];
          const activeCount: number = rules.filter(
            (rule: SimulatedRuleItem): boolean => {
              return rule.isEnabled;
            },
          ).length;
          const stageRoute: Route | undefined = props.stageRoutes[stage.key];

          return (
            <li
              key={stage.key}
              data-testid={`rules-stage-${stage.key}`}
              className="rounded-lg border border-gray-200 bg-white p-4 shadow-sm"
            >
              <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                <div className="flex min-w-0 items-start gap-3">
                  <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-indigo-50 text-xs font-semibold text-indigo-700 ring-1 ring-indigo-200">
                    {stage.order}
                  </span>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-sm font-semibold text-gray-900">
                        {tx(stage.title)}
                      </h3>
                      <Pill
                        text={
                          stage.matchMode === "first-match"
                            ? "First match wins"
                            : "All matches run"
                        }
                        tone={
                          stage.matchMode === "first-match"
                            ? PillTone.Info
                            : PillTone.Neutral
                        }
                      />
                      <Pill
                        text={translator.translateTemplate(
                          "{{active}}/{{total}} enabled",
                          {
                            active: translator.formatNumber(activeCount),
                            total: translator.formatNumber(rules.length),
                          },
                        )}
                        isUserContent={true}
                        tone={
                          activeCount > 0 ? PillTone.Success : PillTone.Paused
                        }
                      />
                    </div>
                    <p className="mt-1 text-sm text-gray-600">
                      {tx(stage.description)}
                    </p>
                    {rules.length > 0 && (
                      <div className="mt-2.5 flex flex-wrap gap-1.5">
                        {rules
                          .slice(0, 5)
                          .map((rule: SimulatedRuleItem): ReactElement => {
                            return (
                              <Pill
                                key={rule.id}
                                text={rule.name}
                                isUserContent={true}
                                tone={
                                  rule.isEnabled
                                    ? PillTone.Neutral
                                    : PillTone.Paused
                                }
                              />
                            );
                          })}
                        {rules.length > 5 && (
                          <span className="self-center text-xs text-gray-600">
                            {translator.translateTemplate("+{{count}} more", {
                              count: translator.formatNumber(rules.length - 5),
                            })}
                          </span>
                        )}
                      </div>
                    )}
                  </div>
                </div>
                {stageRoute && (
                  <div className="shrink-0 self-end sm:self-auto">
                    <Button
                      title="Manage"
                      buttonStyle={ButtonStyleType.OUTLINE}
                      buttonSize={ButtonSize.Small}
                      onClick={() => {
                        Navigation.navigate(stageRoute);
                      }}
                    />
                  </div>
                )}
              </div>
            </li>
          );
        })}
      </ol>
    </div>
  );

  const simulatorContent: ReactElement = (
    <div className="space-y-6" data-testid="rules-simulator-panel">
      <div className="rounded-lg border border-gray-200 bg-white p-5">
        <div className="mb-4">
          <h3 className="text-sm font-semibold text-gray-900">
            {isIncident
              ? tx("Test a sample incident")
              : tx("Test a sample alert")}
          </h3>
          <p className="mt-1 text-sm text-gray-600">
            {isIncident
              ? tx(
                  "Preview which automation rules match and in what order without creating a real incident or paging anyone.",
                )
              : tx(
                  "Preview which automation rules match and in what order without creating a real alert or paging anyone.",
                )}
          </p>
        </div>

        <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
          <div>
            <label
              htmlFor="rule-sim-title"
              className="mb-1 block text-sm font-medium text-gray-700"
            >
              {tx("Title")}
            </label>
            <Input
              id="rule-sim-title"
              dataTestId="rule-sim-title"
              value={sampleTitle}
              placeholder={
                isIncident
                  ? "e.g. Checkout API 5xx error spike"
                  : "e.g. High CPU utilization on prod-web-01"
              }
              onChange={(value: string) => {
                setSampleTitle(value);
              }}
            />
          </div>

          <div>
            <label
              htmlFor="rule-sim-severity"
              className="mb-1 block text-sm font-medium text-gray-700"
            >
              {tx("Severity")}
            </label>
            <Dropdown
              id="rule-sim-severity"
              placeholder="Select severity"
              options={severityOptions}
              value={severityOptions.find((opt: DropdownOption): boolean => {
                return opt.value === sampleSeverityId;
              })}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                setSampleSeverityId(
                  typeof value === "string" ? value : undefined,
                );
              }}
            />
          </div>

          {/*
           * The monitor and the labels are searched on the server as their
           * pickers open (#12434): a project's every monitor is never read
           * for them, and one past the first 10,000 is found as any other.
           */}
          <div>
            <label
              id="rule-sim-monitor-label"
              className="mb-1 block text-sm font-medium text-gray-700"
            >
              {tx("Monitor")}
            </label>
            <EntityDropdown
              id="rule-sim-monitor"
              dataTestId="rule-sim-monitor"
              ariaLabelledby="rule-sim-monitor-label"
              modelType={Monitor}
              labelField="name"
              valueField="_id"
              placeholder="Select Monitor"
              value={sampleMonitorOption}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
                change: DropdownChange,
              ) => {
                const id: string | undefined = readPickedIds(value)[0];

                pickMonitor(
                  id,
                  id
                    ? {
                        value: id,
                        label: change.selectedOptions[0]?.label || id,
                        isUserContent: true,
                      }
                    : undefined,
                );
              }}
            />
          </div>

          <div>
            <label
              id="rule-sim-labels-label"
              className="mb-1 block text-sm font-medium text-gray-700"
            >
              {tx("Labels")}
            </label>
            <EntityDropdown
              id="rule-sim-labels"
              dataTestId="rule-sim-labels"
              ariaLabelledby="rule-sim-labels-label"
              modelType={Label}
              labelField="name"
              valueField="_id"
              isMultiSelect={true}
              enableLabelsTab={false}
              placeholder="Select labels"
              value={sampleLabelOptions}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
                change: DropdownChange,
              ) => {
                setSampleLabelIds(readPickedIds(value));
                setSampleLabelOptions(change.selectedOptions);
              }}
            />
          </div>

          <div className="md:col-span-2">
            <label
              htmlFor="rule-sim-description"
              className="mb-1 block text-sm font-medium text-gray-700"
            >
              {tx("Description")}
            </label>
            <Input
              id="rule-sim-description"
              dataTestId="rule-sim-description"
              value={sampleDescription}
              placeholder="Optional description text tested against description pattern rules"
              onChange={(value: string) => {
                setSampleDescription(value);
              }}
            />
          </div>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-2">
          <Button
            title="Run Simulation"
            dataTestId="run-rule-simulation-btn"
            icon={IconProp.Play}
            buttonStyle={ButtonStyleType.PRIMARY}
            // Until the picked monitor's labels are read, which rules match on.
            isLoading={isReadingMonitor}
            onClick={() => {
              setHasSimulated(true);
            }}
          />
          {hasSimulated && (
            <Button
              title="Reset"
              dataTestId="reset-rule-simulation-btn"
              buttonStyle={ButtonStyleType.OUTLINE}
              onClick={() => {
                setSampleTitle("");
                setSampleDescription("");
                setSampleSeverityId(undefined);
                pickMonitor(undefined);
                setSampleLabelIds([]);
                setSampleLabelOptions([]);
                setHasSimulated(false);
              }}
            />
          )}
        </div>
      </div>

      {simulation && (
        <div className="space-y-4" data-testid="rule-simulation-results">
          <div className="rounded-lg border border-indigo-200 bg-indigo-50/50 p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-sm font-semibold text-gray-900">
                {tx("Simulated Outcome")}
              </h4>
              <Pill
                text={translator.translateTemplate(
                  "{{matched}} of {{total}} rules matched",
                  {
                    matched: translator.formatNumber(
                      simulation.summary.totalRulesMatched,
                    ),
                    total: translator.formatNumber(
                      simulation.summary.totalRulesEvaluated,
                    ),
                  },
                )}
                isUserContent={true}
                tone={
                  simulation.summary.totalRulesMatched > 0
                    ? PillTone.Success
                    : PillTone.Neutral
                }
              />
            </div>

            <dl className="mt-3 grid grid-cols-1 gap-3 text-sm sm:grid-cols-2 lg:grid-cols-3">
              <div className="rounded-md bg-white p-3 ring-1 ring-gray-200">
                <dt className="text-xs font-medium text-gray-600">
                  {tx("Visibility")}
                </dt>
                <dd className="mt-1 font-medium text-gray-900">
                  {simulation.summary.isPrivate ? tx("Private") : tx("Default")}
                </dd>
              </div>
              <div className="rounded-md bg-white p-3 ring-1 ring-gray-200">
                <dt className="text-xs font-medium text-gray-600">
                  {tx("On-Call Policies")}
                </dt>
                <dd className="mt-1 font-medium text-gray-900">
                  {simulation.summary.onCallPolicies.length > 0
                    ? simulation.summary.onCallPolicies.join(", ")
                    : tx("None")}
                </dd>
              </div>
              <div className="rounded-md bg-white p-3 ring-1 ring-gray-200">
                <dt className="text-xs font-medium text-gray-600">
                  {tx("Owners Assigned")}
                </dt>
                <dd className="mt-1 font-medium text-gray-900">
                  {[
                    ...simulation.summary.ownerTeams,
                    ...simulation.summary.ownerUsers,
                  ].length > 0
                    ? [
                        ...simulation.summary.ownerTeams,
                        ...simulation.summary.ownerUsers,
                      ].join(", ")
                    : tx("None")}
                </dd>
              </div>
              <div className="rounded-md bg-white p-3 ring-1 ring-gray-200">
                <dt className="text-xs font-medium text-gray-600">
                  {tx("Labels Added")}
                </dt>
                <dd className="mt-1 font-medium text-gray-900">
                  {simulation.summary.addedLabels.length > 0
                    ? simulation.summary.addedLabels
                        .map((label: { id: string; name: string }): string => {
                          return label.name;
                        })
                        .join(", ")
                    : tx("None")}
                </dd>
              </div>
              <div className="rounded-md bg-white p-3 ring-1 ring-gray-200">
                <dt className="text-xs font-medium text-gray-600">
                  {tx("Runbooks Started")}
                </dt>
                <dd className="mt-1 font-medium text-gray-900">
                  {simulation.summary.runbooks.length > 0
                    ? simulation.summary.runbooks.join(", ")
                    : tx("None")}
                </dd>
              </div>
              <div className="rounded-md bg-white p-3 ring-1 ring-gray-200">
                <dt className="text-xs font-medium text-gray-600">
                  {isIncident ? tx("SLA Target") : tx("Auto-Declared Incident")}
                </dt>
                <dd className="mt-1 font-medium text-gray-900">
                  {isIncident
                    ? simulation.summary.slaRule
                      ? simulation.summary.slaRule.ruleName
                      : tx("None")
                    : simulation.summary.alertToIncidentRule
                      ? simulation.summary.alertToIncidentRule.ruleName
                      : tx("None")}
                </dd>
              </div>
            </dl>
          </div>

          <div className="space-y-3">
            {simulation.stages.map(
              (stageResult: SimulatedStageResult): ReactElement => {
                return (
                  <div
                    key={stageResult.stage.key}
                    data-testid={`sim-stage-${stageResult.stage.key}`}
                    className="rounded-lg border border-gray-200 bg-white p-4"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <span className="flex h-6 w-6 items-center justify-center rounded-full bg-gray-100 text-xs font-semibold text-gray-700">
                          {stageResult.stage.order}
                        </span>
                        <h4 className="text-sm font-semibold text-gray-900">
                          {tx(stageResult.stage.title)}
                        </h4>
                      </div>
                      <Pill
                        text={translator.translateTemplate(
                          "{{matched}} matched",
                          { matched: String(stageResult.matchedCount) },
                        )}
                        isUserContent={true}
                        tone={
                          stageResult.matchedCount > 0
                            ? PillTone.Success
                            : PillTone.Neutral
                        }
                      />
                    </div>

                    {stageResult.rules.length === 0 ? (
                      <p className="mt-2 text-xs text-gray-600">
                        {tx("No rules configured in this stage.")}
                      </p>
                    ) : (
                      <ul className="mt-3 divide-y divide-gray-100">
                        {stageResult.rules.map(
                          (result: SimulatedRuleResult): ReactElement => {
                            const badge: { text: string; tone: PillTone } =
                              getRuleStatusBadge(result.status);

                            return (
                              <li
                                key={result.rule.id}
                                data-testid={`sim-rule-${result.rule.id}`}
                                className="flex flex-col gap-1.5 py-2.5 sm:flex-row sm:items-center sm:justify-between"
                              >
                                <div className="min-w-0">
                                  <div className="flex flex-wrap items-center gap-2">
                                    <span className="text-sm font-medium text-gray-900">
                                      {result.rule.name}
                                    </span>
                                    <Pill text={badge.text} tone={badge.tone} />
                                    {result.usedCascadedLabels && (
                                      <Pill
                                        text="Matched via Label Rules"
                                        tone={PillTone.Info}
                                      />
                                    )}
                                  </div>
                                  <p className="mt-0.5 text-xs text-gray-600">
                                    {result.effectSummary}
                                  </p>
                                </div>
                              </li>
                            );
                          },
                        )}
                      </ul>
                    )}
                  </div>
                );
              },
            )}
          </div>
        </div>
      )}
    </div>
  );

  const tabs: Array<Tab> = [
    {
      name: "Execution Order",
      children: executionOrderContent,
    },
    {
      name: SIMULATOR_TAB_NAME,
      children: simulatorContent,
    },
  ];

  if (props.suppression) {
    const suppression: AlertSuppressionCounts = props.suppression;

    tabs.push({
      name: "Suppression & Silencing",
      children: (
        <div
          className="grid grid-cols-1 gap-4 md:grid-cols-3"
          data-testid="alert-suppression-panel"
        >
          <div className="flex flex-col justify-between rounded-lg border border-gray-200 bg-white p-5">
            <div>
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Icon
                    icon={IconProp.Clock}
                    className="h-5 w-5 text-indigo-600"
                  />
                  <h3 className="text-sm font-semibold text-gray-900">
                    {tx("Maintenance Windows")}
                  </h3>
                </div>
                <Pill
                  text={translator.translateTemplate("{{count}} active", {
                    count: String(suppression.activeMaintenanceCount),
                  })}
                  isUserContent={true}
                  tone={
                    suppression.activeMaintenanceCount > 0
                      ? PillTone.Info
                      : PillTone.Neutral
                  }
                />
              </div>
              <p className="mt-2 text-sm text-gray-600">
                {tx(
                  "Silence alerts and status updates during planned deployments or infrastructure maintenance.",
                )}
              </p>
            </div>
            <div className="mt-4">
              <Button
                title="Manage Maintenance Windows"
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(suppression.maintenanceRoute);
                }}
              />
            </div>
          </div>

          <div className="flex flex-col justify-between rounded-lg border border-gray-200 bg-white p-5">
            <div>
              <div className="flex items-center gap-2">
                <Icon
                  icon={IconProp.AltGlobe}
                  className="h-5 w-5 text-indigo-600"
                />
                <h3 className="text-sm font-semibold text-gray-900">
                  {tx("Monitor Dependencies")}
                </h3>
              </div>
              <p className="mt-2 text-sm text-gray-600">
                {tx(
                  "Suppress downstream alerts automatically when an upstream parent monitor or gateway is down.",
                )}
              </p>
            </div>
            <div className="mt-4">
              <Button
                title="Configure Monitors"
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(suppression.monitorsRoute);
                }}
              />
            </div>
          </div>

          <div className="flex flex-col justify-between rounded-lg border border-gray-200 bg-white p-5">
            <div>
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Icon
                    icon={IconProp.Filter}
                    className="h-5 w-5 text-indigo-600"
                  />
                  <h3 className="text-sm font-semibold text-gray-900">
                    {tx("Grouping & Deduplication")}
                  </h3>
                </div>
                <Pill
                  text={translator.translateTemplate("{{count}} enabled", {
                    count: String(suppression.activeGroupingRulesCount),
                  })}
                  isUserContent={true}
                  tone={
                    suppression.activeGroupingRulesCount > 0
                      ? PillTone.Success
                      : PillTone.Neutral
                  }
                />
              </div>
              <p className="mt-2 text-sm text-gray-600">
                {tx(
                  "Collapse repeated or related alerts into a single episode with time windows and minimum-count thresholds.",
                )}
              </p>
            </div>
            <div className="mt-4">
              <Button
                title="Manage Grouping Rules"
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(suppression.groupingRulesRoute);
                }}
              />
            </div>
          </div>
        </div>
      ),
    });
  }

  return (
    <Card
      title={
        isIncident
          ? "All Incident Rules & Simulator"
          : "All Alert Rules & Simulator"
      }
      description={
        isIncident
          ? "See every incident automation rule in execution order and dry-run a sample incident before changes go live."
          : "See every alert automation rule in execution order, test a sample alert, and manage alert suppression."
      }
    >
      <Tabs
        label={isIncident ? "Incident rules hub" : "Alert rules hub"}
        variant={TabsVariant.Underline}
        tabs={tabs}
        onTabChange={(tab: Tab) => {
          /*
           * Tab state is managed by Tabs and synced to ?tab=. The simulator's
           * first opening - a click, or a link to its tab - reads what its
           * pickers offer.
           */
          if (tab.name === SIMULATOR_TAB_NAME) {
            setHasOpenedSimulator(true);
          }
        }}
      />
    </Card>
  );
};

export default EventRulesHub;
