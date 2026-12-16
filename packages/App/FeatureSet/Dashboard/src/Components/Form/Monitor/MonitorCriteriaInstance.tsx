import CriteriaFilters from "./CriteriaFilters";
import CriteriaRecoveryAndActiveHours from "./CriteriaRecoveryAndActiveHours";
import IncidentOrAlertNote from "./IncidentOrAlertNote";
import {
  CRITERIA_ACTION_FORM_CLASS_NAME,
  CRITERIA_SECTION_CLASS_NAME,
} from "./CriteriaEditorLayout";
import {
  NetworkDeviceCriteriaCatalogue,
  NetworkDeviceCriteriaCatalogueContext,
  NetworkDeviceOidCatalogueEntry,
  NetworkDeviceTableCatalogueEntry,
} from "./CriteriaFilter";
import MonitorCriteriaIncidentsForm from "./MonitorCriteriaIncidentsForm";
import { IncidentRoleOption } from "./MonitorCriteriaIncidentForm";
import IconProp from "Common/Types/Icon/IconProp";
import { CriteriaFilter } from "Common/Types/Monitor/CriteriaFilter";
import { CriteriaIncident } from "Common/Types/Monitor/CriteriaIncident";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import IncidentGroupingConfig from "Common/Types/Monitor/IncomingMonitor/IncidentGroupingConfig";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Radio from "Common/UI/Components/Radio/Radio";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import CollapsibleSection, {
  COLLAPSIBLE_SECTION_BORDERED_FLUSH_ON_PHONES_FRAME_CLASS_NAME,
} from "Common/UI/Components/CollapsibleSection/CollapsibleSection";
import CriteriaFilterUtil from "../../../Utils/Form/Monitor/CriteriaFilter";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";
import MonitorCriteriaAlertsForm from "./MonitorCriteriaAlertsForm";
import { CriteriaAlert } from "Common/Types/Monitor/CriteriaAlert";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorStepMetricViewConfigUtil from "Common/Types/Monitor/MonitorStepMetricViewConfigUtil";
import { MonitorStepLogMonitorUtil } from "Common/Types/Monitor/MonitorStepLogMonitor";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import { isFilterConditionNeeded } from "Common/Types/Filter/FilterConditionUtil";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import CriteriaNameUtil from "../../../Utils/Form/Monitor/CriteriaName";
import { getCriteriaFilterCountText } from "../../../Utils/Form/Monitor/CriteriaFilterCount";
import Link from "Common/UI/Components/Link/Link";
import URL from "Common/Types/API/URL";
import { DOCS_URL } from "Common/UI/Config";
import { OPEN_FOR_EVERY_EMAIL_DOCS_PATH } from "Common/Types/Monitor/IncomingEmailMonitor/OpenForEveryEmail";
import { joinList } from "Common/UI/Utils/ListSeparator";
import {
  getGroupingRecovery,
  GroupingRecovery,
  withAlertsResolvingOnTheirOwn,
  withIncidentsResolvingOnTheirOwn,
} from "../../../Utils/Form/Monitor/GroupingRecovery";

export interface ComponentProps {
  monitorStatusDropdownOptions: Array<DropdownOption>;
  incidentSeverityDropdownOptions: Array<DropdownOption>;
  alertSeverityDropdownOptions: Array<DropdownOption>;
  userDropdownOptions: Array<DropdownOption>;
  incidentRoleOptions?: Array<IncidentRoleOption> | undefined;
  criteriaInstances?: Array<MonitorCriteriaInstance> | undefined;
  monitorType: MonitorType;
  monitorStep: MonitorStep;
  /*
   * For Network Device monitors: the effective health-OID list of the device
   * this step points at, and the names and aliases of the interfaces its last
   * walk found. Both are fetched once per step in MonitorStep and read by the
   * SNMP OID and interface pickers on each criteria filter.
   *
   * isNetworkDeviceCatalogueLoaded says whether that fetch has answered for
   * the currently selected device; until it has, the pickers must not read an
   * empty catalogue as proof that a saved value is gone.
   */
  networkDeviceOidCatalogue?: Array<NetworkDeviceOidCatalogueEntry> | undefined;
  networkDeviceInterfaceNames?: Array<string> | undefined;
  // The device's effective SNMP tables, for the table criteria pickers.
  networkDeviceTableCatalogue?:
    | Array<NetworkDeviceTableCatalogueEntry>
    | undefined;
  isNetworkDeviceCatalogueLoaded?: boolean | undefined;
  value?: undefined | MonitorCriteriaInstance;
  onChange?: undefined | ((value: MonitorCriteriaInstance) => void);
  onDelete?: undefined | (() => void);
  /*
   * The first criteria of the list: it marks "incidents" and "alerts" as
   * defined terms where the choice between them is made; the rest say the
   * same line unmarked, as a page marks a word once.
   */
  isFirstCriteria?: boolean | undefined;
}

const MonitorCriteriaInstanceElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const monitorCriteriaInstance: MonitorCriteriaInstance =
    props.value || new MonitorCriteriaInstance();

  /*
   * Gather the per-series group-by attribute keys from every metric
   * query on this monitor step so the template-variables modal can
   * expose them as per-host / per-container variables
   * (`{{host.name}}`, `{{resource.k8s.container.name}}`, …). When the
   * monitor isn't metric-shaped, this is an empty array and the modal
   * simply doesn't render the series-labels section.
   */
  const seriesAttributeKeys: Array<string> = Array.from(
    new Set([
      ...(
        MonitorStepMetricViewConfigUtil.getMetricViewConfig(
          props.monitorStep?.data,
        )?.queryConfigs || []
      ).flatMap((q: MetricQueryConfigData): Array<string> => {
        return q.metricQueryData?.groupByAttributeKeys || [];
      }),
      /*
       * A Logs monitor's Group By: each group value is a template variable
       * the same way a metric series label is (`{{con_name}}`).
       */
      ...MonitorStepLogMonitorUtil.getGroupByAttributes(
        props.monitorStep?.data?.logMonitor,
      ),
    ]),
  );

  /*
   * Memoized so the provider hands the same object down on every re-render
   * this component does for unrelated reasons - the pickers below rebuild
   * their option lists from it.
   */
  const networkDeviceCatalogue: NetworkDeviceCriteriaCatalogue =
    useMemo((): NetworkDeviceCriteriaCatalogue => {
      return {
        oids: props.networkDeviceOidCatalogue || [],
        tables: props.networkDeviceTableCatalogue || [],
        interfaceNames: props.networkDeviceInterfaceNames || [],
        isLoaded: props.isNetworkDeviceCatalogueLoaded === true,
      };
    }, [
      props.networkDeviceOidCatalogue,
      props.networkDeviceTableCatalogue,
      props.networkDeviceInterfaceNames,
      props.isNetworkDeviceCatalogueLoaded,
    ]);

  const [defaultMonitorStatusId, setDefaultMonitorStatusId] = useState<
    ObjectID | undefined
  >(monitorCriteriaInstance?.data?.monitorStatusId);

  const translator: Translator = useTranslator();

  // All, then Any, each in the reader's language.
  const filterConditionOptions: Array<DropdownOption> =
    DropdownUtil.getDropdownOptionsFromEnum(FilterCondition).map(
      (option: DropdownOption): DropdownOption => {
        return {
          ...option,
          label: translator.translateText(option.label) || option.label,
        };
      },
    );

  // Ties each label to its field, so a screen reader names the field.
  const nameInputId: string = useId();
  const descriptionInputId: string = useId();
  const filterConditionLabelId: string = useId();

  /*
   * The name the filters give this criteria. A criteria added with "Add
   * Criteria" starts with it, and keeps following the filters until the
   * user types a name of their own (CriteriaNameUtil).
   */
  const nameFromFilters: string = CriteriaNameUtil.getNameForCriteria(
    monitorCriteriaInstance,
  );

  const isNameFromFilters: boolean = CriteriaNameUtil.isNameFromFilters({
    name: monitorCriteriaInstance.data?.name,
    filters: monitorCriteriaInstance.data?.filters,
    filterCondition: monitorCriteriaInstance.data?.filterCondition,
  });

  /*
   * Every change to the filters or to how they combine goes through here,
   * so a generated name follows them: "Response Time (in ms) is above 3000"
   * becomes "... is above 5000" when the threshold does. A name the user
   * typed, or one the monitor was seeded with, is left alone.
   */
  const changeFilters: (change: {
    filters?: Array<CriteriaFilter> | undefined;
    filterCondition?: FilterCondition | undefined;
  }) => void = (change: {
    filters?: Array<CriteriaFilter> | undefined;
    filterCondition?: FilterCondition | undefined;
  }): void => {
    const previousFilters: Array<CriteriaFilter> =
      monitorCriteriaInstance.data?.filters || [];
    const previousFilterCondition: FilterCondition =
      monitorCriteriaInstance.data?.filterCondition || FilterCondition.All;

    if (change.filters) {
      monitorCriteriaInstance.setFilters(change.filters);
    }

    if (change.filterCondition) {
      monitorCriteriaInstance.setFilterCondition(change.filterCondition);
    }

    monitorCriteriaInstance.setName(
      CriteriaNameUtil.getNameAfterFiltersChange({
        name: monitorCriteriaInstance.data?.name,
        previous: {
          filters: previousFilters,
          filterCondition: previousFilterCondition,
        },
        next: {
          filters: monitorCriteriaInstance.data?.filters,
          filterCondition: monitorCriteriaInstance.data?.filterCondition,
        },
      }),
    );

    if (props.onChange) {
      props.onChange(MonitorCriteriaInstance.clone(monitorCriteriaInstance));
    }
  };

  useEffect(() => {
    // set first value as default
    if (
      props.monitorStatusDropdownOptions.length > 0 &&
      !defaultMonitorStatusId &&
      props.monitorStatusDropdownOptions[0] &&
      props.monitorStatusDropdownOptions[0].value
    ) {
      setDefaultMonitorStatusId(
        new ObjectID(props.monitorStatusDropdownOptions[0].value.toString()),
      );
    }
  }, [props.monitorStatusDropdownOptions]);

  /*
   * The switch reads the flag first, like the other two actions do, and falls
   * back to "a status was picked" only for criteria saved before
   * changeMonitorStatus existed. Reading the status id alone showed the switch
   * OFF for a criteria whose flag is on but whose status was never chosen -
   * the state where the criteria acts and the form says it does not.
   */
  const [showMonitorStatusChangeControl, setShowMonitorStatusChangeControl] =
    useState<boolean>(
      Boolean(props.value?.data?.changeMonitorStatus) ||
        Boolean(props.value?.data?.monitorStatusId?.id),
    );
  const [showIncidentControl, setShowIncidentControl] = useState<boolean>(
    props.value?.data?.createIncidents || false,
  );

  const [showAlertControl, setShowAlertControl] = useState<boolean>(
    props.value?.data?.createAlerts || false,
  );

  const [showIncidentGrouping, setShowIncidentGrouping] = useState<boolean>(
    Boolean(props.value?.data?.incidentGrouping?.groupByJSONPath),
  );

  // Read from the criteria itself: the switch has nothing to seed.
  const isOpenForEveryEmail: boolean =
    monitorCriteriaInstance.data?.openForEveryEmail === true;

  const incidentGrouping: IncidentGroupingConfig | undefined =
    monitorCriteriaInstance?.data?.incidentGrouping;

  /*
   * Stable ids so every grouping input has a programmatically-associated
   * label (WCAG 1.3.1 / 4.1.2) — the shared Input has no aria-label
   * fallback, so without these it would be announced by placeholder only.
   */
  const groupByLabelId: string = useId();
  const resolvedPathInputId: string = useId();
  const resolvedValueInputId: string = useId();
  const maxKeysLabelId: string = useId();

  // Merge a partial update into the criteria's incidentGrouping config.
  const updateIncidentGrouping: (
    patch: Partial<IncidentGroupingConfig>,
  ) => void = (patch: Partial<IncidentGroupingConfig>): void => {
    const current: IncidentGroupingConfig = monitorCriteriaInstance?.data
      ?.incidentGrouping || {
      groupByJSONPath: "",
    };
    monitorCriteriaInstance.setIncidentGrouping({ ...current, ...patch });
    if (props.onChange) {
      props.onChange(MonitorCriteriaInstance.clone(monitorCriteriaInstance));
    }
  };

  /*
   * What a recovery the payload reports resolves, and what it leaves open
   * because its incident or alert does not resolve on its own (#10550).
   */
  const groupingRecovery: GroupingRecovery = getGroupingRecovery(
    monitorCriteriaInstance.data,
  );

  /*
   * The incident and alert forms below read their rows once, when they are
   * drawn. Turning a row's Auto Resolve on from here draws them again, so
   * they show it.
   */
  const [incidentsFormVersion, setIncidentsFormVersion] = useState<number>(0);
  const [alertsFormVersion, setAlertsFormVersion] = useState<number>(0);

  const turnOnAutoResolve: (kind: "incident" | "alert") => void = (
    kind: "incident" | "alert",
  ): void => {
    if (kind === "incident") {
      monitorCriteriaInstance.setIncidents(
        withIncidentsResolvingOnTheirOwn(
          monitorCriteriaInstance.data?.incidents || [],
        ),
      );
      setIncidentsFormVersion((version: number) => {
        return version + 1;
      });
    } else {
      monitorCriteriaInstance.setAlerts(
        withAlertsResolvingOnTheirOwn(
          monitorCriteriaInstance.data?.alerts || [],
        ),
      );
      setAlertsFormVersion((version: number) => {
        return version + 1;
      });
    }

    if (props.onChange) {
      props.onChange(MonitorCriteriaInstance.clone(monitorCriteriaInstance));
    }
  };

  /*
   * What the folded Filters section says: how many filters, and how they
   * combine once there are two - as the criteria's own folded header says.
   */
  const filterSummary: string = getCriteriaFilterCountText({
    translator: translator,
    filters: monitorCriteriaInstance?.data?.filters,
    filterCondition: monitorCriteriaInstance?.data?.filterCondition,
  });

  /*
   * What the folded Actions section says it does: "Status: Offline, 1
   * incident". Each piece in the reader's language - the section draws its
   * badge as given, so English pieces glued together read English everywhere.
   */
  const getActionsSummary: () => string = (): string => {
    const actions: Array<string> = [];
    if (showMonitorStatusChangeControl) {
      const statusOption: DropdownOption | undefined =
        props.monitorStatusDropdownOptions.find((i: DropdownOption) => {
          return (
            i.value === monitorCriteriaInstance?.data?.monitorStatusId?.id ||
            undefined
          );
        });
      if (statusOption) {
        actions.push(
          translator.translateTemplate("Status: {{status}}", {
            status: translatableTerm(statusOption.label),
          }),
        );
      }
    }
    if (showAlertControl) {
      actions.push(
        translator.translatePlural(
          { one: "{{count}} alert", other: "{{count}} alerts" },
          monitorCriteriaInstance?.data?.alerts?.length || 0,
        ),
      );
    }
    if (showIncidentControl) {
      actions.push(
        translator.translatePlural(
          { one: "{{count}} incident", other: "{{count}} incidents" },
          monitorCriteriaInstance?.data?.incidents?.length || 0,
        ),
      );
    }
    return actions.length > 0
      ? joinList(actions)
      : translator.translateText("No actions") || "No actions";
  };

  const isMetricOnly: boolean = CriteriaFilterUtil.isMetricOnlyMonitorType(
    props.monitorType,
  );

  const isEnabled: boolean = monitorCriteriaInstance?.data?.isEnabled !== false;

  return (
    <div className="mt-4">
      {/*
       * The name, filled in from the filters. The description is optional
       * and lives under Settings, below.
       */}
      <div className="mb-4">
        <div className="mt-3">
          <FieldLabelElement
            title={"Criteria Name"}
            htmlFor={nameInputId}
            required={true}
          />
          <Input
            id={nameInputId}
            dataTestId="monitor-criteria-name-input"
            value={monitorCriteriaInstance?.data?.name?.toString() || ""}
            placeholder={nameFromFilters}
            onChange={(value: string) => {
              monitorCriteriaInstance.setName(value);
              if (props.onChange) {
                props.onChange(
                  MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                );
              }
            }}
            onBlur={() => {
              /*
               * A criteria cannot be saved without a name, so a name cleared
               * and left empty goes back to the one the filters give it -
               * the field never strands the user on "Name is required".
               */
              if (monitorCriteriaInstance.data?.name?.trim()) {
                return;
              }

              monitorCriteriaInstance.setName(nameFromFilters);
              if (props.onChange) {
                props.onChange(
                  MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                );
              }
            }}
          />
          {isNameFromFilters && (
            <p
              className="mt-1 text-xs text-gray-500"
              data-testid="monitor-criteria-name-follows-filters"
            >
              {isMetricOnly
                ? translator.translateText(
                    "Named after the alert rules below. It follows them until you type a name of your own.",
                  )
                : translator.translateText(
                    "Named after the filters below. It follows them until you type a name of your own.",
                  )}
            </p>
          )}
        </div>
      </div>

      {/*
       * Step 1: Condition (Filters / Alert Rules) — always open inside an
       * expanded criteria so users don't fight nested accordions, while
       * preserving flush full-width bands on phones.
       */}
      <section
        data-testid="monitor-criteria-condition-section"
        data-criteria-section-title={isMetricOnly ? "Alert Rules" : "Filters"}
        className={`${COLLAPSIBLE_SECTION_BORDERED_FLUSH_ON_PHONES_FRAME_CLASS_NAME} ${CRITERIA_SECTION_CLASS_NAME}`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-200 bg-gray-50 px-4 py-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <span
              aria-hidden="true"
              className="mt-0.5 flex h-5 w-5 flex-shrink-0 items-center justify-center rounded-full bg-indigo-100 text-xs font-semibold text-indigo-600"
            >
              1
            </span>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-medium text-gray-900">
                  {translator.translateText(
                    isMetricOnly ? "Alert Rules" : "Filters",
                  )}
                </span>
                {filterSummary && (
                  <Pill
                    text={filterSummary}
                    isUserContent={true}
                    tone={PillTone.Neutral}
                    size={PillSize.Small}
                    isDotHidden={true}
                  />
                )}
              </div>
              <p className="mt-0.5 text-xs text-gray-500">
                {translator.translateText(
                  isMetricOnly
                    ? "Define when this alert should trigger based on metric values."
                    : "Add criteria for different monitor properties.",
                )}
              </p>
            </div>
          </div>
        </div>
        <div>
          <div className="p-3 sm:p-4">
            <NetworkDeviceCriteriaCatalogueContext.Provider
              value={networkDeviceCatalogue}
            >
              <CriteriaFilters
                monitorStep={props.monitorStep}
                monitorType={props.monitorType}
                value={monitorCriteriaInstance?.data?.filters || []}
                filterCondition={
                  monitorCriteriaInstance?.data?.filterCondition ||
                  FilterCondition.All
                }
                onChange={(value: Array<CriteriaFilter>) => {
                  changeFilters({
                    filters: value,
                  });
                }}
              />
            </NetworkDeviceCriteriaCatalogueContext.Provider>

            {/*
             * All or Any, once there are two filters to combine
             * (isFilterConditionNeeded): with one, a criteria is met when that
             * filter is, whichever is picked. Below the filters, so it
             * appears without moving the filter just added. Hidden, the
             * criteria keeps the condition it holds - All for a new one - and
             * is saved with it.
             */}
            {isFilterConditionNeeded(
              monitorCriteriaInstance?.data?.filters,
            ) && (
              <div
                className="mt-4"
                data-testid="monitor-criteria-filter-condition"
              >
                <FieldLabelElement
                  id={filterConditionLabelId}
                  title="Match Condition"
                  description={
                    isMetricOnly
                      ? "Should all rules match, or just any one of them?"
                      : "Should all filters match, or just any one of them?"
                  }
                  required={true}
                />
                <Radio
                  ariaLabelledby={filterConditionLabelId}
                  value={
                    monitorCriteriaInstance?.data?.filterCondition ||
                    FilterCondition.All
                  }
                  options={filterConditionOptions}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    changeFilters({
                      filterCondition: value as FilterCondition,
                    });
                  }}
                />
              </div>
            )}
          </div>
        </div>
      </section>

      {/*
       * Step 2: Actions (Status & Alert/Incident) — open directly beneath
       * Condition in a flat 2-part flow; secondary options fold once under
       * Settings below.
       */}
      <section
        data-testid="monitor-criteria-actions-section"
        data-criteria-section-title="Actions"
        className={`${COLLAPSIBLE_SECTION_BORDERED_FLUSH_ON_PHONES_FRAME_CLASS_NAME} ${CRITERIA_SECTION_CLASS_NAME}`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-200 bg-gray-50 px-4 py-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <span
              aria-hidden="true"
              className="mt-0.5 flex h-5 w-5 flex-shrink-0 items-center justify-center rounded-full bg-indigo-100 text-xs font-semibold text-indigo-600"
            >
              2
            </span>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-medium text-gray-900">
                  {translator.translateText("Actions")}
                </span>
                <Pill
                  text={getActionsSummary()}
                  isUserContent={true}
                  tone={PillTone.Neutral}
                  size={PillSize.Small}
                  isDotHidden={true}
                />
              </div>
              <p className="mt-0.5 text-xs text-gray-500">
                {translator.translateText(
                  "Configure what happens when filters match.",
                )}
              </p>
            </div>
          </div>
        </div>
        <div>
          <div className="p-3 sm:p-4">
            <div className="mt-2">
              <Toggle
                value={Boolean(showMonitorStatusChangeControl)}
                title="When filters match, change monitor status."
                onChange={(value: boolean) => {
                  setShowMonitorStatusChangeControl(value);
                  monitorCriteriaInstance.setChangeMonitorStatus(value);

                  if (!value) {
                    monitorCriteriaInstance.setMonitorStatusId(undefined);
                  }

                  if (props.onChange) {
                    props.onChange(
                      MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                    );
                  }
                }}
              />
            </div>

            {showMonitorStatusChangeControl && (
              <div
                className={CRITERIA_ACTION_FORM_CLASS_NAME}
                data-testid="monitor-criteria-status-form"
              >
                {/*
                 * No "(Optional)": the switch above asks for a status change,
                 * and this is the status it changes to.
                 */}
                <FieldLabelElement
                  title="Change monitor status to"
                  description="What would you like the monitor status to be when the criteria have been met?"
                  hideOptionalLabel={true}
                />
                <Dropdown
                  value={props.monitorStatusDropdownOptions.find(
                    (i: DropdownOption) => {
                      return (
                        i.value ===
                          monitorCriteriaInstance?.data?.monitorStatusId?.id ||
                        undefined
                      );
                    },
                  )}
                  options={props.monitorStatusDropdownOptions}
                  /*
                   * The switch above asks for a status change: a status is
                   * always picked, so there is no clear button to empty it.
                   */
                  isClearable={false}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    monitorCriteriaInstance.setMonitorStatusId(
                      value ? new ObjectID(value.toString()) : undefined,
                    );
                    if (props.onChange) {
                      props.onChange(
                        MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                      );
                    }
                  }}
                />
              </div>
            )}

            {/*
             * The difference between the two choices below, in a line beside
             * them, with the words defined on the first criteria.
             */}
            <IncidentOrAlertNote
              marksTerms={props.isFirstCriteria}
              className="mt-4 text-sm leading-5 text-gray-500"
            />

            <div className="mt-4">
              <Toggle
                value={showAlertControl}
                title="When filters match, create an alert."
                tooltip="When you create an alert, it is used to notify the team but is not shown on the status page."
                onChange={(value: boolean) => {
                  setShowAlertControl(value);
                  monitorCriteriaInstance.setCreateAlerts(value);

                  /*
                   * Seed the blank row on the way ON only. Unguarded, switching
                   * OFF an action that had no rows yet *added* one - a row the
                   * user then could not see, because the sub-form below renders
                   * only while the switch is on.
                   */
                  if (
                    value &&
                    (!monitorCriteriaInstance.data?.alerts ||
                      monitorCriteriaInstance.data?.alerts?.length === 0)
                  ) {
                    monitorCriteriaInstance.setAlerts([
                      {
                        title: "",
                        description: "",
                        alertSeverityId: undefined,
                        id: ObjectID.generate().toString(),
                      },
                    ]);
                  }

                  if (props.onChange) {
                    props.onChange(
                      MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                    );
                  }
                }}
              />
            </div>

            {showAlertControl && (
              <div
                className={CRITERIA_ACTION_FORM_CLASS_NAME}
                data-testid="monitor-criteria-alert-form"
              >
                <FieldLabelElement
                  title="Create Alert"
                  hideOptionalLabel={true}
                />

                <MonitorCriteriaAlertsForm
                  key={alertsFormVersion}
                  initialValue={monitorCriteriaInstance?.data?.alerts || []}
                  alertSeverityDropdownOptions={
                    props.alertSeverityDropdownOptions
                  }
                  monitorType={props.monitorType}
                  seriesAttributeKeys={seriesAttributeKeys}
                  onChange={(value: Array<CriteriaAlert>) => {
                    monitorCriteriaInstance.setAlerts(value);
                    if (props.onChange) {
                      props.onChange(
                        MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                      );
                    }
                  }}
                />
              </div>
            )}

            <div className="mt-4">
              <Toggle
                value={showIncidentControl}
                title="When filters match, declare an incident."
                tooltip="When you declare an incident, it is used to notify the team and is shown on the status page as well."
                onChange={(value: boolean) => {
                  setShowIncidentControl(value);
                  monitorCriteriaInstance.setCreateIncidents(value);

                  // Seed on the way ON only - see the alert switch above.
                  if (
                    value &&
                    (!monitorCriteriaInstance.data?.incidents ||
                      monitorCriteriaInstance.data?.incidents?.length === 0)
                  ) {
                    monitorCriteriaInstance.setIncidents([
                      {
                        title: "",
                        description: "",
                        incidentSeverityId: undefined,
                        id: ObjectID.generate().toString(),
                      },
                    ]);
                  }

                  if (props.onChange) {
                    props.onChange(
                      MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                    );
                  }
                }}
              />
            </div>

            {showIncidentControl && (
              <div
                className={CRITERIA_ACTION_FORM_CLASS_NAME}
                data-testid="monitor-criteria-incident-form"
              >
                <FieldLabelElement
                  title="Create Incident"
                  hideOptionalLabel={true}
                />

                <MonitorCriteriaIncidentsForm
                  key={incidentsFormVersion}
                  initialValue={monitorCriteriaInstance?.data?.incidents || []}
                  incidentSeverityDropdownOptions={
                    props.incidentSeverityDropdownOptions
                  }
                  userDropdownOptions={props.userDropdownOptions}
                  incidentRoleOptions={props.incidentRoleOptions}
                  criteriaInstances={props.criteriaInstances}
                  currentCriteriaId={monitorCriteriaInstance.data?.id}
                  allowSeverityEscalation={
                    props.monitorType !== MonitorType.IncomingEmail &&
                    seriesAttributeKeys.length === 0 &&
                    !incidentGrouping?.groupByJSONPath
                  }
                  monitorType={props.monitorType}
                  seriesAttributeKeys={seriesAttributeKeys}
                  onChange={(value: Array<CriteriaIncident>) => {
                    monitorCriteriaInstance.setIncidents(value);
                    if (props.onChange) {
                      props.onChange(
                        MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                      );
                    }
                  }}
                />
              </div>
            )}

            {/*
             * An Incoming Email monitor can open an incident (and alert) for
             * every email instead of one at a time - for people who raise
             * incidents by emailing the address. Only once the criteria opens
             * something; the switch keeps its value while both are off.
             *
             * Below the actions, set apart by a rule: it is not an action of
             * its own, it says how often the alert and incident above open.
             * Its label and help name what the criteria opens.
             */}
            {props.monitorType === MonitorType.IncomingEmail &&
              (showIncidentControl || showAlertControl) && (
                <div
                  className="mt-6 border-t border-gray-100 pt-4"
                  data-testid="monitor-criteria-open-for-every-email"
                >
                  <Toggle
                    value={isOpenForEveryEmail}
                    dataTestId="monitor-criteria-open-for-every-email-toggle"
                    title={
                      showIncidentControl && showAlertControl
                        ? "Open a new incident and alert for every email"
                        : showIncidentControl
                          ? "Open a new incident for every email"
                          : "Open a new alert for every email"
                    }
                    description={
                      <>
                        {translator.translateText(
                          showIncidentControl && showAlertControl
                            ? "Each matching email opens its own incident and alert. Replies are added as notes until they are resolved."
                            : showIncidentControl
                              ? "Each matching email opens its own incident. Replies are added to it as notes until it is resolved."
                              : "Each matching email opens its own alert. Replies are added to it as notes until it is resolved.",
                        )}{" "}
                        {/* Styled as the incident form's docs link above it. */}
                        <Link
                          className="underline text-blue-600 hover:text-blue-800"
                          openInNewTab={true}
                          to={URL.fromString(
                            DOCS_URL.toString() +
                              OPEN_FOR_EVERY_EMAIL_DOCS_PATH,
                          )}
                        >
                          {translator.translateText("How it works")}
                        </Link>
                      </>
                    }
                    onChange={(value: boolean) => {
                      monitorCriteriaInstance.setOpenForEveryEmail(
                        value ? true : undefined,
                      );

                      if (props.onChange) {
                        props.onChange(
                          MonitorCriteriaInstance.clone(
                            monitorCriteriaInstance,
                          ),
                        );
                      }
                    }}
                  />
                </div>
              )}
          </div>
        </div>
      </section>

      {/*
       * Settings — the enable switch, the optional description and, for
       * incoming request monitors, incident grouping.
       */}
      <CollapsibleSection
        title="Settings"
        description="Configure additional settings for this criteria."
        badge={
          translator.translateText(isEnabled ? "Enabled" : "Disabled") ||
          (isEnabled ? "Enabled" : "Disabled")
        }
        variant="bordered"
        defaultCollapsed={
          !showIncidentGrouping &&
          !MonitorCriteriaInstance.hasRecoveryCondition(
            monitorCriteriaInstance?.data,
          ) &&
          !MonitorCriteriaInstance.hasActiveHours(monitorCriteriaInstance?.data)
        }
        isFlushOnPhones={true}
        className={CRITERIA_SECTION_CLASS_NAME}
      >
        <div className="mt-2">
          <Toggle
            value={isEnabled}
            title="Enable this criteria"
            description="When disabled, this criteria will not be evaluated. It will not change the monitor status, create incidents, or trigger alerts."
            onChange={(value: boolean) => {
              monitorCriteriaInstance.setIsEnabled(value);
              if (props.onChange) {
                props.onChange(
                  MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                );
              }
            }}
          />

          {/*
           * Optional: the name already says what the criteria is for. When
           * there is one, it shows under the name in the criteria's header.
           */}
          <div className="mt-4">
            <FieldLabelElement
              title={"Description"}
              htmlFor={descriptionInputId}
            />
            <TextArea
              id={descriptionInputId}
              dataTestId="monitor-criteria-description-input"
              autoGrow={true}
              value={
                monitorCriteriaInstance?.data?.description?.toString() || ""
              }
              onChange={(value: string) => {
                monitorCriteriaInstance.setDescription(value);
                if (props.onChange) {
                  props.onChange(
                    MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                  );
                }
              }}
            />
          </div>

          {/*
           * When it recovers, and when it is judged at all (#10355): two
           * switches, off until someone needs them.
           */}
          {props.monitorStep && (
            <CriteriaRecoveryAndActiveHours
              criteriaInstance={monitorCriteriaInstance}
              monitorType={props.monitorType}
              monitorStep={props.monitorStep}
              onChange={(value: MonitorCriteriaInstance) => {
                props.onChange?.(value);
              }}
            />
          )}

          {props.monitorType === MonitorType.IncomingRequest && (
            <div className="mt-6 border-t border-gray-100 pt-4">
              <Toggle
                value={showIncidentGrouping}
                title="Group incidents and alerts by a payload field"
                description="Open a separate incident and alert for each value of a field in the request body, so one webhook can keep several open."
                onChange={(value: boolean) => {
                  setShowIncidentGrouping(value);
                  if (value) {
                    monitorCriteriaInstance.setIncidentGrouping(
                      monitorCriteriaInstance?.data?.incidentGrouping || {
                        groupByJSONPath: "",
                      },
                    );
                  } else {
                    monitorCriteriaInstance.setIncidentGrouping(undefined);
                  }
                  if (props.onChange) {
                    props.onChange(
                      MonitorCriteriaInstance.clone(monitorCriteriaInstance),
                    );
                  }
                }}
              />

              {showIncidentGrouping && (
                <div className="mt-4 space-y-3 sm:ml-6">
                  {/* Step 1 — what splits incidents apart */}
                  <div className="rounded-md border border-gray-200 bg-white p-3">
                    <div className="flex items-center gap-2">
                      <span className="flex h-5 w-5 flex-shrink-0 items-center justify-center rounded-full bg-indigo-100 text-xs font-semibold text-indigo-600">
                        1
                      </span>
                      <span
                        id={groupByLabelId}
                        className="text-sm font-medium text-gray-900"
                      >
                        {translator.translateText(
                          "Open a separate incident for each…",
                        )}
                      </span>
                    </div>
                    <p className="mb-2 ml-7 mt-1 text-xs text-gray-500">
                      <TranslatedSentence
                        template="A path into the request body — the same {{requestBody}} you reference in incident templates. Every distinct value opens its own incident; add {{wildcard}} to fan out over an array."
                        slots={{
                          requestBody: (
                            <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-700">
                              requestBody
                            </code>
                          ),
                          wildcard: (
                            <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-700">
                              [*]
                            </code>
                          ),
                        }}
                      />
                    </p>
                    <div className="ml-7 font-mono">
                      <Input
                        ariaLabelledby={groupByLabelId}
                        value={incidentGrouping?.groupByJSONPath || ""}
                        placeholder="requestBody.alerts[*].labels.alertname"
                        onChange={(value: string) => {
                          updateIncidentGrouping({ groupByJSONPath: value });
                        }}
                      />
                    </div>
                    <p className="ml-7 mt-1.5 text-xs text-gray-500">
                      {translator.translateText(
                        "e.g. one incident per Grafana alert name.",
                      )}
                    </p>
                  </div>

                  {/* Step 2 — how each grouped incident auto-resolves */}
                  <div className="rounded-md border border-gray-200 bg-white p-3">
                    <div className="flex items-center gap-2">
                      <span className="flex h-5 w-5 flex-shrink-0 items-center justify-center rounded-full bg-indigo-100 text-xs font-semibold text-indigo-600">
                        2
                      </span>
                      <span className="text-sm font-medium text-gray-900">
                        {translator.translateText(
                          "Auto-resolve each incident when…",
                        )}{" "}
                        <span className="font-normal text-gray-500">
                          {translator.translateText("(optional)")}
                        </span>
                      </span>
                    </div>
                    <p className="mb-3 ml-7 mt-1 text-xs text-gray-500">
                      {translator.translateText(
                        "A webhook only describes what is firing right now, so OneUptime cannot tell an incident has recovered unless the payload says so. Set the field and value that signal recovery. Leave blank to resolve these incidents manually.",
                      )}
                    </p>
                    <div className="ml-7 grid grid-cols-1 gap-3 sm:grid-cols-2">
                      <div>
                        <label
                          htmlFor={resolvedPathInputId}
                          className="block text-xs font-medium text-gray-600"
                        >
                          {translator.translateText(
                            "Field that signals recovery",
                          )}
                        </label>
                        <div className="mt-1 font-mono">
                          <Input
                            id={resolvedPathInputId}
                            value={incidentGrouping?.resolvedWhenJSONPath || ""}
                            placeholder="requestBody.alerts[*].status"
                            onChange={(value: string) => {
                              updateIncidentGrouping({
                                resolvedWhenJSONPath: value || undefined,
                              });
                            }}
                          />
                        </div>
                      </div>
                      <div>
                        <label
                          htmlFor={resolvedValueInputId}
                          className="block text-xs font-medium text-gray-600"
                        >
                          {translator.translateText(
                            "Value that means recovered",
                          )}
                        </label>
                        <div className="mt-1 font-mono">
                          <Input
                            id={resolvedValueInputId}
                            value={incidentGrouping?.resolvedWhenValue || ""}
                            placeholder="resolved"
                            onChange={(value: string) => {
                              updateIncidentGrouping({
                                resolvedWhenValue: value || undefined,
                              });
                            }}
                          />
                        </div>
                      </div>
                    </div>
                    {/*
                     * What a recovery resolves - only what is set to resolve
                     * on its own - and, with the switch that would resolve
                     * it, what it leaves open (#10550).
                     */}
                    {groupingRecovery.isNamed && incidentGrouping && (
                      <div
                        className="ml-7 mt-2 space-y-2"
                        data-testid="monitor-criteria-grouping-recovery"
                      >
                        {(groupingRecovery.resolvesIncidents ||
                          groupingRecovery.resolvesAlerts) && (
                          <p className="text-xs text-gray-500">
                            <TranslatedSentence
                              template={
                                groupingRecovery.resolvesIncidents &&
                                groupingRecovery.resolvesAlerts
                                  ? "Resolves an incident and an alert when {{field}} equals {{value}}."
                                  : groupingRecovery.resolvesAlerts
                                    ? "Resolves an alert when {{field}} equals {{value}}."
                                    : "Resolves an incident when {{field}} equals {{value}}."
                              }
                              slots={{
                                field: (
                                  <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-700">
                                    {incidentGrouping.resolvedWhenJSONPath}
                                  </code>
                                ),
                                value: (
                                  <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-700">
                                    {incidentGrouping.resolvedWhenValue}
                                  </code>
                                ),
                              }}
                            />
                          </p>
                        )}

                        {groupingRecovery.leavesIncidentsOpen && (
                          <div
                            className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md border border-amber-200 bg-amber-50 px-2.5 py-2 text-xs text-amber-900"
                            data-testid="monitor-criteria-grouping-incidents-left-open"
                          >
                            <span className="min-w-0 flex-1">
                              {translator.translateText(
                                "A recovery leaves this criteria's incidents open until Auto Resolve Incident is on.",
                              )}
                            </span>
                            <Button
                              title="Turn On Auto Resolve Incident"
                              buttonStyle={ButtonStyleType.NORMAL}
                              buttonSize={ButtonSize.Small}
                              onClick={() => {
                                turnOnAutoResolve("incident");
                              }}
                            />
                          </div>
                        )}

                        {groupingRecovery.leavesAlertsOpen && (
                          <div
                            className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md border border-amber-200 bg-amber-50 px-2.5 py-2 text-xs text-amber-900"
                            data-testid="monitor-criteria-grouping-alerts-left-open"
                          >
                            <span className="min-w-0 flex-1">
                              {translator.translateText(
                                "A recovery leaves this criteria's alerts open until Auto Resolve Alert is on.",
                              )}
                            </span>
                            <Button
                              title="Turn On Auto Resolve Alert"
                              buttonStyle={ButtonStyleType.NORMAL}
                              buttonSize={ButtonSize.Small}
                              onClick={() => {
                                turnOnAutoResolve("alert");
                              }}
                            />
                          </div>
                        )}
                      </div>
                    )}
                  </div>

                  {/* Safety cap — kept compact and out of the way */}
                  <div className="flex items-center justify-between gap-3 rounded-md border border-gray-200 bg-white px-3 py-2.5">
                    <div className="min-w-0">
                      <p
                        id={maxKeysLabelId}
                        className="text-sm font-medium text-gray-900"
                      >
                        {translator.translateText("Max incidents per request")}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-500">
                        {translator.translateText(
                          "Safety cap so a high-cardinality field cannot open unbounded incidents. Defaults to 100.",
                        )}
                      </p>
                    </div>
                    <div className="w-24 flex-shrink-0">
                      <Input
                        ariaLabelledby={maxKeysLabelId}
                        type={InputType.NUMBER}
                        value={
                          incidentGrouping?.maxKeysPerPayload !== undefined
                            ? incidentGrouping.maxKeysPerPayload.toString()
                            : ""
                        }
                        placeholder="100"
                        onChange={(value: string) => {
                          const parsed: number = parseInt(value, 10);
                          updateIncidentGrouping({
                            maxKeysPerPayload:
                              value && !isNaN(parsed) ? parsed : undefined,
                          });
                        }}
                      />
                    </div>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      </CollapsibleSection>

      {/* Delete Criteria Button */}
      <div className="mt-4">
        <Button
          onClick={() => {
            if (props.onDelete) {
              props.onDelete();
            }
          }}
          buttonSize={ButtonSize.Small}
          buttonStyle={ButtonStyleType.DANGER_OUTLINE}
          icon={IconProp.Trash}
          title="Delete Criteria"
        />
      </div>
    </div>
  );
};

export default MonitorCriteriaInstanceElement;
