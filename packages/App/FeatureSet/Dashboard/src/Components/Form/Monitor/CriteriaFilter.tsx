import CriteriaFilterUiUtil, {
  COUNTED_WINDOW_FIELDS,
  PERCENTILE_FIELD_DESCRIPTION,
  PERCENTILE_FIELD_TITLE,
  NO_DATA_DESCRIPTION,
  PREVIOUS_CHECK_CHANGE_FIELD,
  PREVIOUS_CHECK_NO_DATA_DESCRIPTION,
  PREVIOUS_CHECK_WINDOW_DESCRIPTION,
  WINDOW_DESCRIPTION,
} from "../../../Utils/Form/Monitor/CriteriaFilter";
import { CRITERIA_FILTER_BOX_CLASS_NAME } from "./CriteriaEditorLayout";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "Common/Types/Metrics/MetricsViewConfig";
import MetricUnitUtil, { UnitOption } from "Common/Utils/MetricUnitUtil";
import MetricConditionNames, {
  UnknownQuery,
} from "Common/Utils/Monitor/MetricConditionNames";
import {
  AnomalyDetectionSensitivity,
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
  PreviousCheckChangeType,
} from "Common/Types/Monitor/CriteriaFilter";
import {
  DatabaseMetricCategory,
  DatabaseMetricDefinition,
  getAllDatabaseMetrics,
  getDatabaseMetricByMetricType,
  getDatabaseMetricCategoryOrder,
  getDatabaseMetricsForEngine,
} from "Common/Types/Monitor/DatabaseMetricCatalog";
import MonitorMetricType from "Common/Types/Monitor/MonitorMetricType";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorStepMetricViewConfigUtil from "Common/Types/Monitor/MonitorStepMetricViewConfigUtil";
import MonitorType from "Common/Types/Monitor/MonitorType";
import SnmpOidListUtil from "Common/Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import {
  SnmpTableColumn,
  SnmpTableDefinition,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTable";
import SnmpTableListUtil from "Common/Types/Monitor/SnmpMonitor/SnmpTableListUtil";
import {
  TRANSCEIVER_READING_KINDS,
  TRANSCEIVER_READING_UNITS,
  TransceiverReadingKind,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTransceiver";
import { TRANSCEIVER_READING_COLUMN_TITLES } from "../../NetworkDevice/TransceiverViewModel";
import {
  FIBRE_CHANNEL_COUNTERS,
  FIBRE_CHANNEL_COUNTER_TITLES,
  FibreChannelCounter,
} from "Common/Types/Monitor/SnmpMonitor/SnmpFibreChannel";
import SqlDatabaseType from "Common/Types/Monitor/SqlDatabaseType";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CheckboxElement from "Common/UI/Components/Checkbox/Checkbox";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import { getNoDataPolicyMoreFieldsItems } from "./MonitorMoreFields";
import {
  getForecastHorizonChoices,
  TelemetryRuleChoice,
  TelemetryRuleCopy,
} from "../../../Utils/Form/Monitor/TelemetryRule/TelemetryRuleText";
import FieldLabelElement from "Common/UI/Components/Detail/FieldLabel";
import Dropdown, {
  ComponentProps as DropdownProps,
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import React, { FunctionComponent, ReactElement, useEffect } from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * One entry of a network device's EFFECTIVE health-OID list - the list the
 * probe is actually handed on the next poll, which is the linked OID
 * Collection Template's OIDs merged with the device's own (see
 * SnmpOidListUtil.mergeOidLists).
 *
 * `templateName` is set only on the entries the template supplied, so an
 * operator building a criteria can tell an OID shared by every device on that
 * template from one that exists only on this device.
 */
export interface NetworkDeviceOidCatalogueEntry {
  oid: string;
  name?: string | undefined;
  templateName?: string | undefined;
}

/*
 * One of the device's effective SNMP tables (template plus device-specific),
 * with the row names its last walk reported, for the table criteria pickers.
 */
export interface NetworkDeviceTableCatalogueEntry {
  definition: SnmpTableDefinition;
  rowNames: Array<string>;
}

export interface NetworkDeviceCriteriaCatalogue {
  oids: Array<NetworkDeviceOidCatalogueEntry>;
  tables: Array<NetworkDeviceTableCatalogueEntry>;
  /*
   * The device's vendor template (SnmpVendorTemplateUtil.matchDevice), for
   * the alerts only its platform has: a SAN switch's Fibre Channel ones.
   */
  vendorTemplateId?: string | undefined;
  /*
   * Names AND aliases of the monitored interfaces the device's last walk
   * found. Both, because the server scopes a criteria by matching
   * interfaceName against ifName or ifAlias, case-insensitively - see
   * SnmpMonitorCriteria.scopeInterfaces.
   */
  interfaceNames: Array<string>;
  /*
   * False until the fetch for the currently selected device has actually come
   * back. The pickers below tell an operator that a saved OID or interface is
   * gone whenever they cannot find it in the catalogue - which is also true of
   * a catalogue that is merely still loading, so an empty one must stay silent
   * until this flips.
   */
  isLoaded: boolean;
}

export const EMPTY_NETWORK_DEVICE_CRITERIA_CATALOGUE: NetworkDeviceCriteriaCatalogue =
  {
    oids: [],
    tables: [],
    interfaceNames: [],
    isLoaded: false,
  };

/*
 * The catalogue is fetched once per monitor step (MonitorStep.tsx) and read
 * here, three components down, by the OID and interface pickers.
 *
 * It travels the last hop by context because CriteriaFilters - the list
 * wrapper between MonitorCriteriaInstance and this component - has no use for
 * it at all. The provider sits in MonitorCriteriaInstance, which does take the
 * catalogue as an ordinary prop, so every component that has an opinion about
 * this data still receives it explicitly.
 */
export const NetworkDeviceCriteriaCatalogueContext: React.Context<NetworkDeviceCriteriaCatalogue> =
  React.createContext<NetworkDeviceCriteriaCatalogue>(
    EMPTY_NETWORK_DEVICE_CRITERIA_CATALOGUE,
  );

/*
 * Every list of a filter sits in the criteria editor's narrowest box - on a
 * phone, a form three cards deep leaves it about 200px - so each one shows
 * its pick whole, on a second line if it must. Cut to an ellipsis, a filter
 * read "SNMP Walk..." for SNMP Walk Is Succeeding at 390px, and its OID,
 * table and metric picks the same.
 */
export const FilterDropdown: FunctionComponent<DropdownProps> = (
  props: DropdownProps,
): ReactElement => {
  return <Dropdown {...props} wrapsPickedValue={true} />;
};

export interface ComponentProps {
  value: CriteriaFilter | undefined;
  onChange?: undefined | ((value: CriteriaFilter) => void);
  onDelete?: undefined | (() => void);
  monitorType: MonitorType;
  monitorStep: MonitorStep;
}

const CriteriaFilterElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const criteriaFilter: CriteriaFilter | undefined = props.value;

  const networkDeviceCatalogue: NetworkDeviceCriteriaCatalogue =
    React.useContext(NetworkDeviceCriteriaCatalogueContext);

  const [valuePlaceholder, setValuePlaceholder] = React.useState<string>("");

  const [checkOnOptions, setCheckOnOptions] = React.useState<
    Array<DropdownOption>
  >([]);

  const [isLoading, setIsLoading] = React.useState<boolean>(true);

  useEffect(() => {
    setCheckOnOptions(
      CriteriaFilterUiUtil.getCheckOnOptionsByMonitorType(props.monitorType),
    );
    setIsLoading(false);
  }, [props.monitorType]);

  const [filterTypeOptions, setFilterTypeOptions] = React.useState<
    Array<DropdownOption>
  >([]);

  useEffect(() => {
    /*
     * The check's own conditions, and for a DNS answer compared with the
     * previous check only "different from it" and "the same" (#10905).
     */
    setFilterTypeOptions(
      CriteriaFilterUiUtil.getFilterTypeOptions({
        criteriaFilter: criteriaFilter,
        monitorType: props.monitorType,
      }),
    );
    setValuePlaceholder(
      criteriaFilter?.checkOn
        ? CriteriaFilterUiUtil.getFilterTypePlaceholderValueByCheckOn({
            monitorType: props.monitorType,
            checkOn: criteriaFilter?.checkOn,
          })
        : "",
    );
  }, [criteriaFilter]);

  const isMetricOnly: boolean = CriteriaFilterUiUtil.isMetricOnlyMonitorType(
    props.monitorType,
  );

  // Auto-select MetricValue for metric-only monitor types (Kubernetes, Metrics)
  useEffect(() => {
    if (
      isMetricOnly &&
      criteriaFilter &&
      criteriaFilter.checkOn !== CheckOn.MetricValue
    ) {
      props.onChange?.({
        ...criteriaFilter,
        checkOn: CheckOn.MetricValue,
        /*
         * The condition travels with the check. A filter seeded elsewhere
         * (a brand new criteria starts on "Is Online") carries a condition
         * that a metric threshold has no use for, and the Condition
         * dropdown would render nothing at all - so carry it over only
         * when it still applies, and otherwise start on the default.
         */
        filterType: CriteriaFilterUiUtil.getFilterTypeOrDefault({
          checkOn: CheckOn.MetricValue,
          filterType: criteriaFilter.filterType,
        }),
      });
    }
  }, [isMetricOnly]);

  if (isLoading) {
    return <></>;
  }

  const filterConditionValue: DropdownOption | undefined =
    filterTypeOptions.find((i: DropdownOption) => {
      return i.value === criteriaFilter?.filterType;
    });

  /*
   * Saved by this form as "5", by the API, Terraform and the form's own
   * defaults as 5: both are the same option.
   */
  const evaluateOverTimeMinutesValue: DropdownOption | undefined =
    CriteriaFilterUiUtil.getEvaluateOverTimeMinutesOption(
      criteriaFilter?.evaluateOverTimeOptions?.timeValueInMinutes,
    );

  const overTimeNoDataPolicy: NoDataPolicy =
    criteriaFilter?.evaluateOverTimeOptions?.onNoDataPolicy ||
    NoDataPolicy.Ignore;

  const evalOverTimeDropdownOptions: Array<DropdownOption> =
    CriteriaFilterUiUtil.getEvaluateOverTimeTypeOptions(
      criteriaFilter,
      props.monitorType,
    );

  /*
   * A true/false filter (Is Online and the like) saved with an aggregate is
   * judged as All Values, so show that rather than a blank dropdown.
   */
  const evaluateOverTimeTypeValue: DropdownOption | undefined =
    evalOverTimeDropdownOptions.find((item: DropdownOption) => {
      return (
        item.value ===
        CriteriaFilterUtil.getEffectiveEvaluateOverTimeType(
          criteriaFilter,
          props.monitorType,
        )
      );
    });

  /*
   * A metric criteria reduces its series' data points with the six it always
   * had: its query's own aggregation reads percentiles, and its window is
   * its query's, so counting checks is no choice of its.
   */
  const metricAggregationOptions: Array<DropdownOption> =
    CriteriaFilterUtil.getMetricAggregationTypes().map(
      (item: EvaluateOverTimeType): DropdownOption => {
        return {
          value: item,
          label: item,
        };
      },
    );

  /*
   * The window type the server judges with (#10355): what the number under
   * the Evaluate dropdown counts, or the percentile it reads.
   */
  const effectiveOverTimeType: EvaluateOverTimeType | undefined =
    CriteriaFilterUtil.getEffectiveEvaluateOverTimeType(
      criteriaFilter,
      props.monitorType,
    );

  const countedWindowField:
    | { title: string; description: string; unit: string }
    | undefined = effectiveOverTimeType
    ? COUNTED_WINDOW_FIELDS[effectiveOverTimeType]
    : undefined;

  const countComparison: { filterType: FilterType; value: number } =
    CriteriaFilterUtil.getCountComparison(criteriaFilter);

  const countComparisonOptions: Array<DropdownOption> =
    CriteriaFilterUiUtil.getCountComparisonOptions();

  const percentileOptions: Array<DropdownOption> =
    CriteriaFilterUiUtil.getPercentileOptions();

  /*
   * Compared with the previous check (#10821): a measured value takes how
   * far from it, and no value of its own; a yes or no check neither.
   */
  const isPreviousCheck: boolean =
    effectiveOverTimeType === EvaluateOverTimeType.PreviousCheck;
  const comparesValueWithPreviousCheck: boolean =
    CriteriaFilterUtil.comparesValueWithPreviousCheck(
      criteriaFilter,
      props.monitorType,
    );
  const previousCheckChange: {
    type: PreviousCheckChangeType;
    value: number;
  } = CriteriaFilterUtil.getPreviousCheckChange(criteriaFilter);
  const previousCheckChangeTypeOptions: Array<DropdownOption> =
    CriteriaFilterUiUtil.getPreviousCheckChangeTypeOptions();
  const isPreviousCheckChangeShown: boolean =
    comparesValueWithPreviousCheck &&
    CriteriaFilterUtil.isPreviousCheckChangeComparison(
      criteriaFilter?.filterType,
    );

  const metricAggregationValue: DropdownOption | undefined =
    metricAggregationOptions.find((i: DropdownOption) => {
      return (
        i.value === criteriaFilter?.metricMonitorOptions?.metricAggregationType
      );
    });

  /*
   * Collect metric variables from whichever metric-shaped monitor sub-config is
   * populated on this step (metricMonitor, hostMonitor, kubernetesMonitor,
   * dockerMonitor, dockerSwarmMonitor, podmanMonitor, proxmoxMonitor,
   * vmwareMonitor, xcpNgMonitor, cephMonitor, iotMonitor). Centralized in MonitorStepMetricViewConfigUtil so
   * a new metric-shaped monitor type can't silently leave this dropdown empty.
   */
  const metricViewConfig: MetricsViewConfig | undefined =
    MonitorStepMetricViewConfigUtil.getMetricViewConfig(
      props.monitorStep?.data,
      props.monitorType,
    );

  const metricVariables: Array<string> =
    MonitorStepMetricViewConfigUtil.getMetricVariables(
      props.monitorStep?.data,
      props.monitorType,
    );

  // now make this into dropdown options.
  const metricVariableOptions: Array<DropdownOption> = metricVariables.map(
    (item: string) => {
      return {
        value: item,
        label: item,
      };
    },
  );

  /*
   * What the condition names when the step has no such query or formula: it
   * was deleted (#20119). The reader picks another one, so none is shown.
   */
  const unknownQuery: UnknownQuery | null =
    MetricConditionNames.getUnknownQuery({
      step: props.monitorStep?.data,
      monitorType: props.monitorType,
      condition: criteriaFilter,
    });

  // A condition that names none is about the first one.
  const selectedMetricVariableOption: DropdownOption | undefined = unknownQuery
    ? undefined
    : metricVariableOptions.find((i: DropdownOption) => {
        return MetricConditionNames.isSameName(
          i.value,
          criteriaFilter?.metricMonitorOptions?.metricAlias,
        );
      }) || metricVariableOptions[0];

  /*
   * Resolve the native unit of the currently selected metric alias so the
   * threshold input can offer a compatible unit dropdown (e.g. ms/sec/min
   * when the metric is in ms). Checks queries first, then formulas.
   */
  const selectedMetricUnit: string | undefined = (() => {
    const alias: string | undefined =
      (selectedMetricVariableOption?.value as string | undefined) ||
      criteriaFilter?.metricMonitorOptions?.metricAlias;
    if (!alias) {
      return undefined;
    }

    const matchedQuery: MetricQueryConfigData | undefined =
      metricViewConfig?.queryConfigs?.find((q: MetricQueryConfigData) => {
        return q.metricAliasData?.metricVariable === alias;
      });
    if (matchedQuery?.metricAliasData?.legendUnit) {
      return matchedQuery.metricAliasData.legendUnit;
    }

    const matchedFormula: MetricFormulaConfigData | undefined =
      metricViewConfig?.formulaConfigs?.find((f: MetricFormulaConfigData) => {
        return f.metricAliasData?.metricVariable === alias;
      });
    return matchedFormula?.metricAliasData?.legendUnit || undefined;
  })();

  const thresholdUnitOptions: Array<UnitOption> =
    MetricUnitUtil.getCompatibleUnits(selectedMetricUnit);

  /*
   * Default the dropdown to the metric's own unit when the user hasn't
   * picked one yet, so the label next to the value always reads the way
   * they configured the metric.
   */
  const currentThresholdUnitValue: string | undefined =
    criteriaFilter?.metricMonitorOptions?.thresholdUnit ||
    MetricUnitUtil.getCanonicalUnitValue(selectedMetricUnit);

  const selectedThresholdUnitOption: DropdownOption | undefined =
    thresholdUnitOptions.find((o: UnitOption) => {
      return o.value === currentThresholdUnitValue;
    });

  return (
    <div>
      {/*
       * A box from sm up, and a band across the criteria's box on a phone
       * (CriteriaEditorLayout).
       */}
      <div
        className={CRITERIA_FILTER_BOX_CLASS_NAME}
        data-testid="criteria-filter-box"
      >
        {/* Hide Filter Type dropdown for metric-only monitors since MetricValue is the only option */}
        {!isMetricOnly && (
          <div className="">
            <FieldLabelElement title="Filter Type" />
            {/*
             * Never cleared: a filter checks something. A cleared Filter
             * Type left a filter that checked nothing, and its × took a
             * sixth of a phone's list.
             */}
            <FilterDropdown
              value={checkOnOptions.find((i: DropdownOption) => {
                return i.value === criteriaFilter?.checkOn;
              })}
              options={checkOnOptions}
              ariaLabel="Filter Type"
              isClearable={false}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                const checkOn: CheckOn = value?.toString() as CheckOn;

                props.onChange?.({
                  checkOn: checkOn,
                  /*
                   * Start the new check on its default condition rather
                   * than clearing it. An empty Filter Condition sits
                   * unnoticed next to fields that are all filled in, and
                   * a criteria saved without one never matches anything.
                   */
                  filterType:
                    CriteriaFilterUiUtil.getDefaultFilterTypeByCheckOn(checkOn),
                  value: undefined,
                  evaluateOverTime: false,
                  evaluateOverTimeOptions: undefined,
                  // Same for a transceiver reading: received power first.
                  ...(checkOn === CheckOn.SnmpTransceiverReading
                    ? {
                        snmpMonitorOptions: {
                          transceiverReading: TransceiverReadingKind.RxPower,
                        },
                      }
                    : {}),
                  // And for a Fibre Channel counter: CRC errors first.
                  ...(checkOn === CheckOn.SnmpFibreChannelCounterPerSecond
                    ? {
                        snmpMonitorOptions: {
                          fibreChannelCounter: FibreChannelCounter.CrcErrors,
                        },
                      }
                    : {}),
                });
              }}
            />
          </div>
        )}

        {criteriaFilter?.checkOn &&
          criteriaFilter?.checkOn === CheckOn.DiskUsagePercent && (
            <div className="mt-1">
              <FieldLabelElement
                title="Disk Path"
                description="The mount point or device to check. Enter * to check every disk, with a separate alert for each."
              />

              <Input
                placeholder={"* or C:\\ or /mnt/data or /dev/sda1"}
                value={criteriaFilter?.serverMonitorOptions?.diskPath?.toString()}
                onChange={(value: string) => {
                  props.onChange?.({
                    ...criteriaFilter,
                    serverMonitorOptions: {
                      diskPath: value,
                    },
                  });
                }}
              />
            </div>
          )}

        {criteriaFilter?.checkOn &&
          criteriaFilter?.checkOn === CheckOn.ResultValue && (
            <div className="mt-1">
              <FieldLabelElement
                title="Field Path (Optional)"
                description="Compare one field of the result, such as status or data.items[0].value, instead of the whole value."
              />

              <Input
                placeholder="status or data.items[0].value"
                value={
                  criteriaFilter?.customCodeMonitorOptions?.resultValuePath ||
                  ""
                }
                onChange={(value: string) => {
                  props.onChange?.({
                    ...criteriaFilter,
                    customCodeMonitorOptions: {
                      ...criteriaFilter?.customCodeMonitorOptions,
                      resultValuePath: value || undefined,
                    },
                  });
                }}
              />
            </div>
          )}

        {criteriaFilter?.checkOn &&
          (criteriaFilter.checkOn === CheckOn.SnmpOidValue ||
            criteriaFilter.checkOn === CheckOn.SnmpOidExists ||
            criteriaFilter.checkOn === CheckOn.SnmpOidRatePerSecond) &&
          (() => {
            /*
             * The options are the device's effective OID list, fetched once
             * per step. This used to read monitorStep.data.snmpMonitor.oids -
             * a field belonging to the retired standalone SNMP monitor type,
             * which a Network Device step never populates. The dropdown was
             * therefore empty for everyone, snmpMonitorOptions.oid was never
             * set, and both OID criteria bailed out server-side with no OID
             * to evaluate. Nobody could alert on a health OID at all.
             */
            const oidOptions: Array<DropdownOption> =
              networkDeviceCatalogue.oids.map(
                (entry: NetworkDeviceOidCatalogueEntry): DropdownOption => {
                  const oidLabel: string = entry.name
                    ? `${entry.name} (${entry.oid})`
                    : entry.oid;

                  return {
                    value: entry.oid,
                    label: entry.templateName
                      ? translator.translateTemplate(
                          "{{oid}} - from template {{template}}",
                          { oid: oidLabel, template: entry.templateName },
                        )
                      : oidLabel,
                    /*
                     * The OID's name as its MIB writes it, or a sentence in
                     * the reader's words already: never looked up again.
                     */
                    isUserContent: true,
                  };
                },
              );

            const savedOid: string = SnmpOidListUtil.normalizeOid(
              criteriaFilter?.snmpMonitorOptions?.oid,
            );

            let selectedOidOption: DropdownOption | undefined = oidOptions.find(
              (option: DropdownOption) => {
                return (
                  SnmpOidListUtil.normalizeOid(option.value.toString()) ===
                  savedOid
                );
              },
            );

            /*
             * A saved OID that is no longer in the catalogue - a template
             * dropped it, or this step was pointed at a different device -
             * used to render a blank Dropdown while the stale value stayed in
             * the criteria: the form claimed nothing was selected while the
             * monitor still evaluated an OID nothing polls. Now it is listed,
             * selected, and labelled with why it will never match.
             *
             * Only once the catalogue has loaded, though - an empty catalogue
             * is also what the first render of a perfectly healthy monitor
             * looks like, and accusing it of being broken for the length of a
             * fetch is worse than saying nothing.
             */
            if (savedOid && !selectedOidOption) {
              selectedOidOption = {
                value: savedOid,
                label: networkDeviceCatalogue.isLoaded
                  ? translator.translateTemplate(
                      "{{oid}} - no longer collected by this device",
                      { oid: savedOid },
                    )
                  : savedOid,
              };
              oidOptions.push(selectedOidOption);
            }

            const isDeviceSelected: boolean = Boolean(
              props.monitorStep.data?.networkDeviceMonitor?.networkDeviceId,
            );

            return (
              <div className="mt-1">
                <FieldLabelElement
                  title="OID"
                  description="Which of the health OIDs this device collects should this criteria evaluate?"
                />
                {oidOptions.length === 0 ? (
                  <p className="text-sm text-gray-500">
                    {translator.translateText(
                      isDeviceSelected
                        ? "This device collects no health OIDs yet. Link an OID Collection Template, or add device-specific Health OIDs, on the device's Settings page - CPU, memory, temperature, fans and power supplies live there. Per-port traffic, errors and up/down are already collected by the interface walk, so they need no OID here."
                        : "Choose the network device for this monitor in the configuration above, and the health OIDs it collects are listed here.",
                    )}
                  </p>
                ) : (
                  <FilterDropdown
                    value={selectedOidOption}
                    options={oidOptions}
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      props.onChange?.({
                        ...criteriaFilter,
                        snmpMonitorOptions: {
                          ...criteriaFilter?.snmpMonitorOptions,
                          oid: value?.toString(),
                        },
                      });
                    }}
                  />
                )}
              </div>
            );
          })()}

        {criteriaFilter?.checkOn === CheckOn.SnmpTransceiverReading &&
          (() => {
            /*
             * Which of the optic's five readings this criteria compares. A
             * new one starts on received power (see the Filter Type above);
             * one saved without a reading is not evaluated, and shows the
             * placeholder until one is picked.
             */
            const readingOptions: Array<DropdownOption> =
              TRANSCEIVER_READING_KINDS.map(
                (kind: TransceiverReadingKind): DropdownOption => {
                  return {
                    value: kind,
                    label: `${
                      translator.translateText(
                        TRANSCEIVER_READING_COLUMN_TITLES[kind],
                      ) || TRANSCEIVER_READING_COLUMN_TITLES[kind]
                    } (${TRANSCEIVER_READING_UNITS[kind]})`,
                  };
                },
              );

            const savedReading: string =
              criteriaFilter?.snmpMonitorOptions?.transceiverReading || "";

            const selectedReadingOption: DropdownOption | undefined =
              readingOptions.find((option: DropdownOption) => {
                return option.value === savedReading;
              });

            return (
              <div className="mt-1" data-testid="transceiver-reading-picker">
                <FieldLabelElement
                  title="Transceiver Reading"
                  description="Which reading of the optic to compare: power (dBm), temperature (°C), voltage (V) or bias current (mA). Every lane is compared."
                />
                <FilterDropdown
                  value={selectedReadingOption}
                  options={readingOptions}
                  placeholder="Choose a reading"
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    props.onChange?.({
                      ...criteriaFilter,
                      snmpMonitorOptions: {
                        ...criteriaFilter?.snmpMonitorOptions,
                        transceiverReading: value?.toString() || undefined,
                      },
                    });
                  }}
                />
              </div>
            );
          })()}

        {criteriaFilter?.checkOn === CheckOn.SnmpFibreChannelCounterPerSecond &&
          (() => {
            /*
             * Which of the port's Fibre Channel counters this criteria
             * compares. A new one starts on CRC errors (see the Filter Type
             * above); one saved without a counter is not evaluated, and shows
             * the placeholder until one is picked.
             */
            const counterOptions: Array<DropdownOption> =
              FIBRE_CHANNEL_COUNTERS.map(
                (counter: FibreChannelCounter): DropdownOption => {
                  return {
                    value: counter,
                    label:
                      translator.translateText(
                        FIBRE_CHANNEL_COUNTER_TITLES[counter],
                      ) || FIBRE_CHANNEL_COUNTER_TITLES[counter],
                  };
                },
              );

            const savedCounter: string =
              criteriaFilter?.snmpMonitorOptions?.fibreChannelCounter || "";

            const selectedCounterOption: DropdownOption | undefined =
              counterOptions.find((option: DropdownOption) => {
                return option.value === savedCounter;
              });

            return (
              <div className="mt-1" data-testid="fibre-channel-counter-picker">
                <FieldLabelElement
                  title="Fibre Channel Counter"
                  description="Which of the port's counters to compare, per second: errors, discards, or credit loss when a slow device stops returning credit."
                />
                <FilterDropdown
                  value={selectedCounterOption}
                  options={counterOptions}
                  placeholder="Choose a counter"
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    props.onChange?.({
                      ...criteriaFilter,
                      snmpMonitorOptions: {
                        ...criteriaFilter?.snmpMonitorOptions,
                        fibreChannelCounter: value?.toString() || undefined,
                      },
                    });
                  }}
                />
              </div>
            );
          })()}

        {criteriaFilter?.checkOn &&
          CriteriaFilterUtil.isInterfaceScopedCheckOn(criteriaFilter.checkOn) &&
          (() => {
            const savedInterfaceName: string =
              criteriaFilter?.snmpMonitorOptions?.interfaceName || "";

            /*
             * "*" first, then the names and aliases the device's last walk
             * actually reported - the server accepts either, so the picker
             * offers both.
             *
             * The free-text input below stays, and has to: "*" is
             * not an interface, and a port that has not been walked yet - a
             * device registered minutes ago, a line card about to go in - is
             * a legitimate thing to write a criteria against before it shows
             * up here.
             */
            const interfaceOptions: Array<DropdownOption> = [
              {
                value: "*",
                label: "* - every monitored interface, alerting separately",
              },
              ...networkDeviceCatalogue.interfaceNames.map(
                (interfaceName: string): DropdownOption => {
                  return {
                    value: interfaceName,
                    label: interfaceName,
                    // The device's own name for its interface, as written.
                    isUserContent: true,
                  };
                },
              ),
            ];

            /*
             * The server matches interfaceName against name and alias
             * case-insensitively, so the picker resolves the saved value the
             * same way rather than showing "nothing selected" for a name that
             * does in fact match.
             */
            let selectedInterfaceOption: DropdownOption | undefined =
              interfaceOptions.find((option: DropdownOption) => {
                return (
                  option.value.toString().toLowerCase() ===
                  savedInterfaceName.toLowerCase()
                );
              });

            /*
             * Same rule as the OID picker: never show an empty control next
             * to a value that is saved. A port that has since dropped off the
             * walk is shown as selected and said to be off the list - but,
             * again like the OID picker, only once the catalogue has actually
             * loaded. Before that the value stands on its own, unjudged.
             */
            if (savedInterfaceName && !selectedInterfaceOption) {
              selectedInterfaceOption = {
                value: savedInterfaceName,
                label: networkDeviceCatalogue.isLoaded
                  ? translator.translateTemplate(
                      "{{interface}} - not on this device's last interface walk",
                      { interface: savedInterfaceName },
                    )
                  : savedInterfaceName,
                // A name, or a sentence in the reader's words already.
                isUserContent: true,
              };
            }

            return (
              <div className="mt-1">
                <FieldLabelElement
                  title="Interface (Optional)"
                  description="One interface, by name or alias (e.g. Gi0/1). Leave empty for one combined alert, or pick * for a separate alert per interface."
                />
                <FilterDropdown
                  value={selectedInterfaceOption}
                  options={interfaceOptions}
                  placeholder="Every monitored interface (combined)"
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    props.onChange?.({
                      ...criteriaFilter,
                      snmpMonitorOptions: {
                        ...criteriaFilter?.snmpMonitorOptions,
                        interfaceName: value?.toString() || undefined,
                      },
                    });
                  }}
                />
                <p className="text-xs text-gray-500 mt-2">
                  {translator.translateText(
                    "Or type a name or alias - for an interface this device has not walked yet.",
                  )}
                </p>
                <Input
                  value={savedInterfaceName}
                  placeholder="* or Gi0/1"
                  onChange={(value: string) => {
                    props.onChange?.({
                      ...criteriaFilter,
                      snmpMonitorOptions: {
                        ...criteriaFilter?.snmpMonitorOptions,
                        interfaceName: value || undefined,
                      },
                    });
                  }}
                />
              </div>
            );
          })()}

        {criteriaFilter?.checkOn &&
          (criteriaFilter.checkOn === CheckOn.SnmpTableValue ||
            criteriaFilter.checkOn === CheckOn.SnmpTableRowCount ||
            criteriaFilter.checkOn === CheckOn.SnmpTableRowIsUnhealthy) &&
          (() => {
            const savedTableKey: string = SnmpTableListUtil.normalizeKey(
              criteriaFilter?.snmpMonitorOptions?.tableKey,
            );

            const tableOptions: Array<DropdownOption> =
              networkDeviceCatalogue.tables.map(
                (entry: NetworkDeviceTableCatalogueEntry): DropdownOption => {
                  return {
                    value: entry.definition.key,
                    label: entry.definition.name,
                    // A table's name, as its template names it.
                    isUserContent: true,
                  };
                },
              );

            let selectedTableOption: DropdownOption | undefined =
              tableOptions.find((option: DropdownOption) => {
                return option.value.toString() === savedTableKey;
              });

            // Same rule as the OID picker: never hide a saved value.
            if (savedTableKey && !selectedTableOption) {
              selectedTableOption = {
                value: savedTableKey,
                label: networkDeviceCatalogue.isLoaded
                  ? translator.translateTemplate(
                      "{{table}} - no longer collected by this device",
                      { table: savedTableKey },
                    )
                  : savedTableKey,
              };
              tableOptions.push(selectedTableOption);
            }

            const selectedTable: NetworkDeviceTableCatalogueEntry | undefined =
              networkDeviceCatalogue.tables.find(
                (entry: NetworkDeviceTableCatalogueEntry): boolean => {
                  return entry.definition.key === savedTableKey;
                },
              );

            const columnOptions: Array<DropdownOption> = (
              selectedTable?.definition.columns || []
            ).map((column: SnmpTableColumn): DropdownOption => {
              return {
                value: SnmpOidListUtil.normalizeOid(column.oid),
                label: `${column.name} (${SnmpOidListUtil.normalizeOid(column.oid)})`,
                // A column's name and its OID, as the table writes them.
                isUserContent: true,
              };
            });

            const savedColumnOid: string = SnmpOidListUtil.normalizeOid(
              criteriaFilter?.snmpMonitorOptions?.tableColumnOid,
            );

            const selectedColumnOption: DropdownOption | undefined =
              columnOptions.find((option: DropdownOption) => {
                return option.value.toString() === savedColumnOid;
              }) ||
              (savedColumnOid
                ? { value: savedColumnOid, label: savedColumnOid }
                : undefined);

            const savedRow: string =
              criteriaFilter?.snmpMonitorOptions?.tableRow || "";

            const rowOptions: Array<DropdownOption> = [
              {
                value: "*",
                label: "* - every row, alerting separately",
              },
              ...(selectedTable?.rowNames || []).map(
                (rowName: string): DropdownOption => {
                  // A row's name, as the device reports it.
                  return {
                    value: rowName,
                    label: rowName,
                    isUserContent: true,
                  };
                },
              ),
            ];

            const selectedRowOption: DropdownOption | undefined =
              rowOptions.find((option: DropdownOption) => {
                return (
                  option.value.toString().toLowerCase() ===
                  savedRow.toLowerCase()
                );
              }) ||
              (savedRow ? { value: savedRow, label: savedRow } : undefined);

            const isDeviceSelected: boolean = Boolean(
              props.monitorStep.data?.networkDeviceMonitor?.networkDeviceId,
            );

            const setOption: (
              patch: Partial<NonNullable<CriteriaFilter["snmpMonitorOptions"]>>,
            ) => void = (
              patch: Partial<NonNullable<CriteriaFilter["snmpMonitorOptions"]>>,
            ): void => {
              props.onChange?.({
                ...criteriaFilter,
                snmpMonitorOptions: {
                  ...criteriaFilter?.snmpMonitorOptions,
                  ...patch,
                },
              });
            };

            return (
              <div className="mt-1 space-y-3">
                <div>
                  <FieldLabelElement
                    title="SNMP Table"
                    description="Which of the tables this device walks should this criteria evaluate?"
                  />
                  {tableOptions.length === 0 ? (
                    <p className="text-sm text-gray-500">
                      {translator.translateText(
                        isDeviceSelected
                          ? "This device walks no SNMP tables yet. Add tables on the device's Settings page, or link an OID Collection Template that has them - the vendor templates for Sophos, Extreme, Cambium, HPE Aruba and Ubiquiti UniFi include IPsec tunnels, fabric neighbours, Wi-Fi access points, radios and SSIDs, and hardware tables."
                          : "Choose the network device for this monitor in the configuration above, and the SNMP tables it walks are listed here.",
                      )}
                    </p>
                  ) : (
                    <FilterDropdown
                      value={selectedTableOption}
                      options={tableOptions}
                      onChange={(
                        value: DropdownValue | Array<DropdownValue> | null,
                      ) => {
                        setOption({
                          tableKey: value?.toString() || undefined,
                          tableColumnOid: undefined,
                          tableRow: savedRow || undefined,
                        });
                      }}
                    />
                  )}
                </div>

                {criteriaFilter?.checkOn === CheckOn.SnmpTableValue ? (
                  <div>
                    <FieldLabelElement
                      title="Column"
                      description="The column to compare, row by row. Numbers compare as numbers; text compares against both the raw value and its label."
                    />
                    <FilterDropdown
                      value={selectedColumnOption}
                      options={columnOptions}
                      placeholder="Choose a column"
                      onChange={(
                        value: DropdownValue | Array<DropdownValue> | null,
                      ) => {
                        setOption({
                          tableColumnOid: value?.toString() || undefined,
                        });
                      }}
                    />
                  </div>
                ) : (
                  <></>
                )}

                <div>
                  <FieldLabelElement
                    title="Row (Optional)"
                    description="Leave empty to evaluate every row as one combined alert, pick * to raise a separate alert for each row, or name one row."
                  />
                  <FilterDropdown
                    value={selectedRowOption}
                    options={rowOptions}
                    placeholder="Every row (combined)"
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      setOption({
                        tableRow: value?.toString() || undefined,
                      });
                    }}
                  />
                  <Input
                    value={savedRow}
                    placeholder="* or a row name"
                    onChange={(value: string) => {
                      setOption({ tableRow: value || undefined });
                    }}
                  />
                </div>
              </div>
            );
          })()}

        {criteriaFilter?.checkOn === CheckOn.SnmpTrapVarbindValue ? (
          <div className="mt-1">
            <FieldLabelElement
              title="Varbind OID (Optional)"
              description="Compare only this varbind and its instances (such as .0). Leave empty to search every varbind in the trap."
            />
            <Input
              value={criteriaFilter?.snmpMonitorOptions?.oid || ""}
              placeholder="1.3.6.1.4.1.2604.5.1.8.1.2"
              onChange={(value: string) => {
                props.onChange?.({
                  ...criteriaFilter,
                  snmpMonitorOptions: {
                    ...criteriaFilter?.snmpMonitorOptions,
                    oid: value || undefined,
                  },
                });
              }}
            />
          </div>
        ) : (
          <></>
        )}

        {criteriaFilter?.checkOn === CheckOn.DatabaseMetric &&
          (() => {
            const databaseType: SqlDatabaseType | undefined =
              props.monitorStep?.data?.databaseMonitor?.databaseType;

            /*
             * Offer only what the connected engine can actually produce.
             * Stock MySQL has no deadlock counter and SQL Server has no
             * fixed connection ceiling, so a threshold on either would sit
             * permanently unmet - a rule that looks like coverage and is
             * not. Before an engine has been chosen the whole catalog is
             * the honest answer; the note below says so.
             */
            const metrics: Array<DatabaseMetricDefinition> = databaseType
              ? getDatabaseMetricsForEngine(databaseType)
              : getAllDatabaseMetrics();

            const categoryOrder: Array<DatabaseMetricCategory> =
              getDatabaseMetricCategoryOrder();

            /*
             * A metric's name in the reader's words, a key of the catalog's
             * (#8354): the options sort by it and draw it, never looking it
             * up again.
             */
            const databaseMetricNameOf: (
              metric: DatabaseMetricDefinition,
            ) => string = (metric: DatabaseMetricDefinition): string => {
              return (
                translator.translateText(metric.friendlyName) ||
                metric.friendlyName
              );
            };

            const metricOptions: Array<DropdownOption> = [...metrics]
              .sort(
                (
                  a: DatabaseMetricDefinition,
                  b: DatabaseMetricDefinition,
                ): number => {
                  const categoryDifference: number =
                    categoryOrder.indexOf(a.category) -
                    categoryOrder.indexOf(b.category);

                  if (categoryDifference !== 0) {
                    return categoryDifference;
                  }

                  // By the name the reader reads, in their language's order.
                  return databaseMetricNameOf(a).localeCompare(
                    databaseMetricNameOf(b),
                    translator.language,
                  );
                },
              )
              .map((metric: DatabaseMetricDefinition): DropdownOption => {
                /*
                 * The metric's name in the reader's words, as the other
                 * metric pickers write it, and its unit: put together
                 * here, so never looked up again.
                 */
                const name: string = databaseMetricNameOf(metric);

                return {
                  value: metric.metricType,
                  label: metric.unit ? `${name} (${metric.unit})` : name,
                  isUserContent: true,
                  isInPageDirection: true,
                };
              });

            const savedMetricType: MonitorMetricType | undefined =
              criteriaFilter?.databaseMonitorOptions?.metricType;

            let selectedMetricOption: DropdownOption | undefined =
              metricOptions.find((option: DropdownOption) => {
                return option.value === savedMetricType;
              });

            /*
             * Same rule as the OID picker above: never draw an empty
             * control over a value that is saved. Switching the engine on
             * the step below leaves criteria naming series the new engine
             * never writes, and a blank dropdown would claim nothing was
             * chosen while the monitor still evaluated that series.
             */
            if (savedMetricType && !selectedMetricOption) {
              const staleMetric: DatabaseMetricDefinition | null =
                getDatabaseMetricByMetricType(savedMetricType);

              selectedMetricOption = {
                value: savedMetricType,
                label: staleMetric
                  ? translator.translateTemplate(
                      "{{metric}} - not collected by {{engine}}",
                      {
                        metric: databaseMetricNameOf(staleMetric),
                        engine: databaseType || "",
                      },
                    )
                  : savedMetricType.toString(),
                // A sentence in the reader's words already, or a stored value.
                isUserContent: true,
              };

              metricOptions.push(selectedMetricOption);
            }

            const selectedMetric: DatabaseMetricDefinition | null =
              savedMetricType
                ? getDatabaseMetricByMetricType(savedMetricType)
                : null;

            return (
              <div className="mt-1">
                <FieldLabelElement
                  title="Metric"
                  description="Which of the health metrics the probe collects should this criteria compare against?"
                />
                <FilterDropdown
                  value={selectedMetricOption}
                  options={metricOptions}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    props.onChange?.({
                      ...criteriaFilter,
                      databaseMonitorOptions: {
                        ...criteriaFilter?.databaseMonitorOptions,
                        metricType: value?.toString() as MonitorMetricType,
                      },
                    });
                  }}
                />
                {/*
                 * What the metric is, in the reader's language: the
                 * catalog's description is a key, looked up here once
                 * (#8014).
                 */}
                {selectedMetric ? (
                  <p
                    className="text-xs text-gray-500 mt-2"
                    data-testid="database-metric-description"
                  >
                    {translator.translateText(selectedMetric.description)}
                  </p>
                ) : (
                  <></>
                )}
                {!databaseType ? (
                  <p className="text-xs text-gray-500 mt-2">
                    {translator.translateText(
                      "Choose a database engine on the Monitor Details step first - every metric in the catalogue is listed until then, including ones your engine cannot report.",
                    )}
                  </p>
                ) : (
                  <></>
                )}
              </div>
            );
          })()}

        {criteriaFilter?.checkOn &&
          criteriaFilter?.checkOn === CheckOn.MetricValue && (
            <div className="mt-1">
              <FieldLabelElement
                title={isMetricOnly ? "Metric" : "Select Metric Variable"}
                description={
                  isMetricOnly
                    ? "Which metric query should this alert rule check?"
                    : undefined
                }
              />
              <FilterDropdown
                value={selectedMetricVariableOption}
                options={metricVariableOptions}
                error={
                  unknownQuery
                    ? translator.translateTemplate(
                        'The monitor has no query or formula named "{{name}}". Choose what this condition compares.',
                        { name: unknownQuery.name },
                      )
                    : undefined
                }
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  /*
                   * Reset thresholdUnit when the metric changes — the new
                   * metric may be in a different unit family, and keeping a
                   * stale unit would silently mis-scale the threshold.
                   */
                  props.onChange?.({
                    ...criteriaFilter,
                    metricMonitorOptions: {
                      ...criteriaFilter?.metricMonitorOptions,
                      metricAlias: value?.toString(),
                      thresholdUnit: undefined,
                    },
                  });
                }}
              />
            </div>
          )}

        {/* A forecast reads every value of the window into one trend. */}
        {criteriaFilter?.checkOn &&
          criteriaFilter?.checkOn === CheckOn.MetricValue &&
          !CriteriaFilterUtil.isForecastFilterType(
            criteriaFilter?.filterType,
          ) && (
            <div className="mt-1">
              <FieldLabelElement
                title={isMetricOnly ? "Aggregation" : "Select Aggregation"}
                description={
                  isMetricOnly
                    ? "How to combine multiple data points (e.g. Average, Max, Min)."
                    : undefined
                }
              />
              <FilterDropdown
                value={metricAggregationValue}
                options={metricAggregationOptions}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  props.onChange?.({
                    ...criteriaFilter,
                    metricMonitorOptions: {
                      ...criteriaFilter?.metricMonitorOptions,
                      metricAggregationType:
                        value?.toString() as EvaluateOverTimeType,
                    },
                  });
                }}
              />
            </div>
          )}

        {!criteriaFilter?.checkOn ||
          (criteriaFilter?.checkOn && (
            <div className="mt-1">
              <FieldLabelElement
                title={isMetricOnly ? "Condition" : "Filter Condition"}
                description={
                  isMetricOnly ? "When should this alert trigger?" : undefined
                }
              />
              {/*
               * Never cleared either: a filter with no condition never
               * matches anything.
               */}
              <FilterDropdown
                value={filterConditionValue}
                options={filterTypeOptions}
                ariaLabel={isMetricOnly ? "Condition" : "Filter Condition"}
                isClearable={false}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  props.onChange?.({
                    ...criteriaFilter,
                    filterType: value?.toString() as FilterType,
                    value: undefined,
                  });
                }}
              />
            </div>
          ))}

        {!criteriaFilter?.checkOn ||
          (criteriaFilter?.checkOn &&
            CriteriaFilterUtil.hasValueField({
              checkOn: criteriaFilter?.checkOn,
              filterType: criteriaFilter?.filterType,
            }) &&
            // Its threshold comes from the previous check (#10821).
            !comparesValueWithPreviousCheck &&
            !CriteriaFilterUiUtil.isDropdownValueField({
              checkOn: criteriaFilter?.checkOn,
            }) && (
              <div className="mt-1">
                <FieldLabelElement
                  title={isMetricOnly ? "Threshold" : "Value"}
                  description={
                    isMetricOnly
                      ? thresholdUnitOptions.length > 0
                        ? "The value and unit to compare against."
                        : "The value to compare against."
                      : undefined
                  }
                />
                {criteriaFilter?.checkOn === CheckOn.MetricValue &&
                thresholdUnitOptions.length > 0 ? (
                  <div className="flex gap-2 items-start">
                    <div className="flex-1">
                      <Input
                        placeholder={valuePlaceholder}
                        value={criteriaFilter?.value?.toString()}
                        onChange={(value: string) => {
                          props.onChange?.({
                            ...criteriaFilter,
                            value: value || "",
                            metricMonitorOptions: {
                              ...criteriaFilter?.metricMonitorOptions,
                              thresholdUnit: currentThresholdUnitValue,
                            },
                          });
                        }}
                      />
                    </div>
                    <div className="w-56">
                      <FilterDropdown
                        value={selectedThresholdUnitOption}
                        options={thresholdUnitOptions.map((o: UnitOption) => {
                          return { value: o.value, label: o.label };
                        })}
                        onChange={(
                          value: DropdownValue | Array<DropdownValue> | null,
                        ) => {
                          props.onChange?.({
                            ...criteriaFilter,
                            metricMonitorOptions: {
                              ...criteriaFilter?.metricMonitorOptions,
                              thresholdUnit: value?.toString(),
                            },
                          });
                        }}
                      />
                    </div>
                  </div>
                ) : (
                  <Input
                    placeholder={valuePlaceholder}
                    value={criteriaFilter?.value?.toString()}
                    ariaLabel={translator.translateText(
                      isMetricOnly ? "Threshold" : "Value",
                    )}
                    onChange={(value: string) => {
                      props.onChange?.({
                        ...criteriaFilter,
                        value: value || "",
                      });
                    }}
                  />
                )}
              </div>
            ))}

        {!criteriaFilter?.checkOn ||
          (criteriaFilter?.checkOn &&
            CriteriaFilterUtil.hasValueField({
              checkOn: criteriaFilter?.checkOn,
              filterType: criteriaFilter?.filterType,
            }) &&
            !comparesValueWithPreviousCheck &&
            CriteriaFilterUiUtil.isDropdownValueField({
              checkOn: criteriaFilter?.checkOn,
            }) && (
              <div className="mt-1">
                <FieldLabelElement title="Value" />
                <FilterDropdown
                  ariaLabel="Value"
                  options={CriteriaFilterUiUtil.getDropdownOptionsByCheckOn({
                    checkOn: criteriaFilter?.checkOn,
                  })}
                  value={CriteriaFilterUiUtil.getDropdownOptionsByCheckOn({
                    checkOn: criteriaFilter?.checkOn,
                  }).find((i: DropdownOption) => {
                    return i.value === criteriaFilter?.value;
                  })}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    props.onChange?.({
                      ...criteriaFilter,
                      value: value?.toString(),
                    });
                  }}
                />
              </div>
            ))}

        {/*
         * Evaluate over a period of time, after what the filter checks, so a
         * filter reads in order: Response Body, Not Contains, "App Title",
         * then for how long. The window's settings sit indented under the
         * box they belong to.
         */}
        {criteriaFilter?.checkOn &&
          CriteriaFilterUtil.isEvaluateOverTimeFilter(
            criteriaFilter.checkOn,
            props.monitorType,
          ) && (
            <div className="mt-3" data-testid="criteria-filter-over-time">
              <CheckboxElement
                value={criteriaFilter?.evaluateOverTime}
                title={"Evaluate this criteria over a period of time"}
                dataTestId="criteria-filter-evaluate-over-time"
                onChange={(value: boolean) => {
                  props.onChange?.(
                    CriteriaFilterUiUtil.setEvaluateOverTime({
                      criteriaFilter: criteriaFilter,
                      evaluateOverTime: value,
                    }),
                  );
                }}
              />

              {/*
               * The window's three settings always hold a value - ticking the
               * box gives them one - so none of them offers a clear (x): a
               * cleared "For the last" left a ticked box over no window, and
               * the filter was judged on the latest check alone. Each is
               * named for screen readers by its label, which the labels
               * above them are not wired to.
               */}
              {criteriaFilter.evaluateOverTime ? (
                <div
                  className="mt-2 ml-7 space-y-1"
                  data-testid="criteria-filter-over-time-options"
                >
                  <div>
                    <FieldLabelElement
                      title="Evaluate"
                      description={CriteriaFilterUiUtil.getEvaluateOverTimeTypeDescription(
                        criteriaFilter,
                        props.monitorType,
                      )}
                    />
                    <FilterDropdown
                      value={evaluateOverTimeTypeValue}
                      options={evalOverTimeDropdownOptions}
                      ariaLabel="Evaluate"
                      isClearable={false}
                      onChange={(
                        value: DropdownValue | Array<DropdownValue> | null,
                      ) => {
                        props.onChange?.(
                          CriteriaFilterUiUtil.setEvaluateOverTimeType({
                            criteriaFilter: criteriaFilter,
                            evaluateOverTimeType:
                              value?.toString() as EvaluateOverTimeType,
                            monitorType: props.monitorType,
                          }),
                        );
                      }}
                    />
                  </div>

                  {/*
                   * A count of the window's checks (#10355): how many must
                   * match, what share of them, or how often they changed -
                   * "Greater Than 30 checks". Shown only for a count, so the
                   * window of an average or of every check stays as it was.
                   */}
                  {countedWindowField && (
                    <div
                      className="mt-1"
                      data-testid="criteria-filter-over-time-count"
                    >
                      <FieldLabelElement
                        title={countedWindowField.title}
                        description={countedWindowField.description}
                      />
                      <div className="flex flex-wrap items-center gap-2">
                        <div className="min-w-[12rem] flex-1">
                          <FilterDropdown
                            value={countComparisonOptions.find(
                              (option: DropdownOption): boolean => {
                                return (
                                  option.value === countComparison.filterType
                                );
                              },
                            )}
                            options={countComparisonOptions}
                            /*
                             * Named by the row, as its number box is: the
                             * filter's own Filter Condition sits above.
                             */
                            ariaLabel={countedWindowField.title}
                            isClearable={false}
                            onChange={(
                              value:
                                | DropdownValue
                                | Array<DropdownValue>
                                | null,
                            ) => {
                              props.onChange?.(
                                CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                                  criteriaFilter: criteriaFilter,
                                  change: {
                                    countFilterType:
                                      value?.toString() as FilterType,
                                  },
                                }),
                              );
                            }}
                          />
                        </div>
                        <div className="w-28">
                          <Input
                            type={InputType.NUMBER}
                            dataTestId="criteria-filter-over-time-count-value"
                            ariaLabel={countedWindowField.title}
                            value={String(countComparison.value)}
                            onChange={(value: string) => {
                              const count: number = Number(value);

                              props.onChange?.(
                                CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                                  criteriaFilter: criteriaFilter,
                                  change: {
                                    // A number, as the API and Terraform send it.
                                    countValue:
                                      value.trim() !== "" &&
                                      Number.isFinite(count)
                                        ? count
                                        : 0,
                                  },
                                }),
                              );
                            }}
                          />
                        </div>
                        <span className="text-sm text-gray-500">
                          {translator.translateText(countedWindowField.unit) ||
                            countedWindowField.unit}
                        </span>
                      </div>
                    </div>
                  )}

                  {/*
                   * How far from the previous check a measured value must be
                   * (#10821): "50 Percentage" above it for Greater Than, below
                   * it for Less Than. Equal To and Not Equal To compare with
                   * the previous value itself, and take none.
                   */}
                  {isPreviousCheckChangeShown && (
                    <div
                      className="mt-1"
                      data-testid="criteria-filter-over-time-previous-check-change"
                    >
                      <FieldLabelElement
                        title={PREVIOUS_CHECK_CHANGE_FIELD.title}
                        description={PREVIOUS_CHECK_CHANGE_FIELD.description}
                      />
                      <div className="flex flex-wrap items-center gap-2">
                        <div className="w-28">
                          <Input
                            type={InputType.NUMBER}
                            dataTestId="criteria-filter-over-time-previous-check-change-value"
                            ariaLabel={PREVIOUS_CHECK_CHANGE_FIELD.title}
                            value={String(previousCheckChange.value)}
                            onChange={(value: string) => {
                              const change: number = Number(value);

                              props.onChange?.(
                                CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                                  criteriaFilter: criteriaFilter,
                                  change: {
                                    // A number, as the API and Terraform send it.
                                    changeValue:
                                      value.trim() !== "" &&
                                      Number.isFinite(change) &&
                                      change >= 0
                                        ? change
                                        : 0,
                                  },
                                }),
                              );
                            }}
                          />
                        </div>
                        <div className="min-w-[12rem] flex-1">
                          <FilterDropdown
                            value={previousCheckChangeTypeOptions.find(
                              (option: DropdownOption): boolean => {
                                return (
                                  option.value === previousCheckChange.type
                                );
                              },
                            )}
                            options={previousCheckChangeTypeOptions}
                            ariaLabel={PREVIOUS_CHECK_CHANGE_FIELD.title}
                            isClearable={false}
                            onChange={(
                              value:
                                | DropdownValue
                                | Array<DropdownValue>
                                | null,
                            ) => {
                              props.onChange?.(
                                CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                                  criteriaFilter: criteriaFilter,
                                  change: {
                                    changeType:
                                      value?.toString() as PreviousCheckChangeType,
                                  },
                                }),
                              );
                            }}
                          />
                        </div>
                      </div>
                    </div>
                  )}

                  {effectiveOverTimeType ===
                    EvaluateOverTimeType.Percentile && (
                    <div
                      className="mt-1"
                      data-testid="criteria-filter-over-time-percentile"
                    >
                      <FieldLabelElement
                        title={PERCENTILE_FIELD_TITLE}
                        description={PERCENTILE_FIELD_DESCRIPTION}
                      />
                      <FilterDropdown
                        value={percentileOptions.find(
                          (option: DropdownOption): boolean => {
                            return (
                              option.value ===
                              CriteriaFilterUtil.getPercentile(criteriaFilter)
                            );
                          },
                        )}
                        options={percentileOptions}
                        ariaLabel={PERCENTILE_FIELD_TITLE}
                        isClearable={false}
                        onChange={(
                          value: DropdownValue | Array<DropdownValue> | null,
                        ) => {
                          props.onChange?.(
                            CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                              criteriaFilter: criteriaFilter,
                              change: { percentile: Number(value) },
                            }),
                          );
                        }}
                      />
                    </div>
                  )}

                  <div className="mt-1">
                    <FieldLabelElement
                      title="For the last"
                      description={
                        isPreviousCheck
                          ? PREVIOUS_CHECK_WINDOW_DESCRIPTION
                          : WINDOW_DESCRIPTION
                      }
                    />
                    <FilterDropdown
                      value={evaluateOverTimeMinutesValue}
                      options={CriteriaFilterUiUtil.getEvaluateOverTimeMinutesOptions()}
                      ariaLabel="For the last"
                      isClearable={false}
                      onChange={(
                        value: DropdownValue | Array<DropdownValue> | null,
                      ) => {
                        props.onChange?.(
                          CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                            criteriaFilter: criteriaFilter,
                            change: {
                              // A number, as the API and Terraform send it.
                              timeValueInMinutes: Number(value),
                            },
                          }),
                        );
                      }}
                    />
                  </div>

                  <div className="mt-1">
                    <FieldLabelElement
                      title="If No Data"
                      description={
                        isPreviousCheck
                          ? PREVIOUS_CHECK_NO_DATA_DESCRIPTION
                          : NO_DATA_DESCRIPTION
                      }
                    />
                    <FilterDropdown
                      value={{
                        value: overTimeNoDataPolicy,
                        label: overTimeNoDataPolicy,
                      }}
                      options={[
                        {
                          value: NoDataPolicy.Ignore,
                          label: NoDataPolicy.Ignore,
                        },
                        {
                          value: NoDataPolicy.TreatAsZero,
                          label: NoDataPolicy.TreatAsZero,
                        },
                        {
                          value: NoDataPolicy.Trigger,
                          label: NoDataPolicy.Trigger,
                        },
                      ]}
                      ariaLabel="If No Data"
                      isClearable={false}
                      onChange={(
                        value: DropdownValue | Array<DropdownValue> | null,
                      ) => {
                        props.onChange?.(
                          CriteriaFilterUiUtil.setEvaluateOverTimeOption({
                            criteriaFilter: criteriaFilter,
                            change: {
                              onNoDataPolicy: value?.toString() as NoDataPolicy,
                            },
                          }),
                        );
                      }}
                    />
                  </div>

                  {/*
                   * The filter as one sentence, as the criteria list will say
                   * it: "Check if "Is Online" is false on more than 30 checks
                   * in the past 8 hours". What the choices above add up to,
                   * read as they are made.
                   */}
                  <p
                    className="mt-2 text-sm text-gray-500"
                    data-testid="criteria-filter-over-time-sentence"
                  >
                    {CriteriaFilterUiUtil.translateFilterToText(
                      criteriaFilter,
                      props.monitorType,
                      translator,
                    )}
                  </p>
                </div>
              ) : (
                <></>
              )}
            </div>
          )}

        {(criteriaFilter?.checkOn === CheckOn.MetricValue ||
          criteriaFilter?.checkOn === CheckOn.SpanCount ||
          criteriaFilter?.checkOn === CheckOn.LogCount ||
          criteriaFilter?.checkOn === CheckOn.ExceptionCount ||
          criteriaFilter?.checkOn ===
            CheckOn.SnmpInterfaceUtilizationPercent) &&
          CriteriaFilterUtil.isAnomalyFilterType(
            criteriaFilter?.filterType,
          ) && (
            <div className="mt-1">
              <FieldLabelElement
                title="Sensitivity"
                description="Lower sensitivity means a wider expected range and fewer alerts."
              />
              <FilterDropdown
                value={(() => {
                  const v: AnomalyDetectionSensitivity =
                    (criteriaFilter?.metricMonitorOptions?.anomalyDetection
                      ?.sensitivity as
                      | AnomalyDetectionSensitivity
                      | undefined) || AnomalyDetectionSensitivity.Medium;
                  return {
                    value: v,
                    label:
                      v === AnomalyDetectionSensitivity.Low
                        ? "Low (4σ — egregious deviations only)"
                        : v === AnomalyDetectionSensitivity.High
                          ? "High (2σ — noisier, very stable services)"
                          : "Medium (3σ — recommended)",
                  };
                })()}
                options={[
                  {
                    value: AnomalyDetectionSensitivity.Low,
                    label: "Low (4σ — egregious deviations only)",
                  },
                  {
                    value: AnomalyDetectionSensitivity.Medium,
                    label: "Medium (3σ — recommended)",
                  },
                  {
                    value: AnomalyDetectionSensitivity.High,
                    label: "High (2σ — noisier, very stable services)",
                  },
                ]}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  props.onChange?.({
                    ...criteriaFilter,
                    metricMonitorOptions: {
                      ...criteriaFilter?.metricMonitorOptions,
                      anomalyDetection: {
                        ...criteriaFilter?.metricMonitorOptions
                          ?.anomalyDetection,
                        sensitivity:
                          value?.toString() as AnomalyDetectionSensitivity,
                      },
                    },
                  });
                }}
              />
              <div className="mt-3">
                <FieldLabelElement
                  title="Baseline Window"
                  description="How many days of history to compare against. Longer windows catch monthly cycles; shorter ones adapt faster."
                />
                <FilterDropdown
                  value={(() => {
                    const days: number =
                      criteriaFilter?.metricMonitorOptions?.anomalyDetection
                        ?.windowDays || 14;
                    return {
                      value: days,
                      label:
                        days === 14
                          ? "14 days (default)"
                          : days === 28
                            ? "28 days (longer warm-up, smoother)"
                            : days === 60
                              ? "60 days (monthly seasonality)"
                              : days === 90
                                ? "90 days (quarterly cycles)"
                                : translator.translatePlural(
                                    {
                                      one: "{{count}} day",
                                      other: "{{count}} days",
                                    },
                                    days,
                                  ),
                    };
                  })()}
                  options={[
                    { value: 14, label: "14 days (default)" },
                    { value: 28, label: "28 days (longer warm-up, smoother)" },
                    { value: 60, label: "60 days (monthly seasonality)" },
                    { value: 90, label: "90 days (quarterly cycles)" },
                  ]}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    const parsed: number = Number(value?.toString() || "14");
                    props.onChange?.({
                      ...criteriaFilter,
                      metricMonitorOptions: {
                        ...criteriaFilter?.metricMonitorOptions,
                        anomalyDetection: {
                          ...criteriaFilter?.metricMonitorOptions
                            ?.anomalyDetection,
                          windowDays: Number.isFinite(parsed) ? parsed : 14,
                        },
                      },
                    });
                  }}
                />
              </div>
              <p className="mt-2 text-xs text-gray-500">
                {translator.translateText(
                  criteriaFilter?.checkOn === CheckOn.ExceptionCount
                    ? TelemetryRuleCopy.exceptionAnomalyHint
                    : 'Anomaly detection requires at least the chosen window of telemetry history before firing — until then the rule sits in "Learning" state and produces no alerts.',
                )}
              </p>
            </div>
          )}

        {criteriaFilter?.checkOn === CheckOn.MetricValue &&
          CriteriaFilterUtil.isForecastFilterType(
            criteriaFilter?.filterType,
          ) && (
            <div className="mt-1">
              <FieldLabelElement
                title={TelemetryRuleCopy.forecastHorizonTitle}
                description="How far ahead to follow the trend before comparing it with the threshold."
              />
              <FilterDropdown
                ariaLabel={TelemetryRuleCopy.forecastHorizonTitle}
                isClearable={false}
                value={(() => {
                  const hours: number =
                    CriteriaFilterUtil.getForecastHorizonInHours(
                      criteriaFilter,
                    );
                  const choice: TelemetryRuleChoice<number> | undefined =
                    getForecastHorizonChoices({
                      current: hours,
                      translator,
                    }).find((item: TelemetryRuleChoice<number>) => {
                      return item.value === hours;
                    });
                  return choice
                    ? { value: choice.value, label: choice.label }
                    : undefined;
                })()}
                options={getForecastHorizonChoices({
                  current:
                    CriteriaFilterUtil.getForecastHorizonInHours(
                      criteriaFilter,
                    ),
                  translator,
                }).map((choice: TelemetryRuleChoice<number>) => {
                  return { value: choice.value, label: choice.label };
                })}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  const hours: number = Number(value?.toString());

                  if (!Number.isFinite(hours) || hours <= 0) {
                    return;
                  }

                  props.onChange?.({
                    ...criteriaFilter,
                    metricMonitorOptions: {
                      ...criteriaFilter?.metricMonitorOptions,
                      forecast: {
                        ...criteriaFilter?.metricMonitorOptions?.forecast,
                        horizonInHours: hours,
                      },
                    },
                  });
                }}
              />
              <p className="mt-2 text-xs text-gray-500">
                {translator.translateText(TelemetryRuleCopy.forecastHint)}
              </p>
            </div>
          )}

        {criteriaFilter?.checkOn &&
          criteriaFilter?.checkOn === CheckOn.MetricValue && (
            <div className="mt-4">
              {/*
               * More fields, folded like every form's: what happens when the
               * query returns no data. Its header shows the policy once it
               * is not the default (Ignore).
               */}
              <FoldedSection
                title={MORE_FIELDS_SECTION_TITLE}
                items={getNoDataPolicyMoreFieldsItems(
                  criteriaFilter?.metricMonitorOptions?.onNoDataPolicy,
                )}
                dataTestId="criteria-filter-more-fields"
              >
                <div>
                  <FieldLabelElement
                    title="If No Data"
                    description="What should happen when the query returns no data points in the evaluation window?"
                  />
                  <FilterDropdown
                    value={(() => {
                      const v: NoDataPolicy =
                        criteriaFilter?.metricMonitorOptions?.onNoDataPolicy ||
                        NoDataPolicy.Ignore;
                      return { value: v, label: v };
                    })()}
                    options={[
                      {
                        value: NoDataPolicy.Ignore,
                        label: NoDataPolicy.Ignore,
                      },
                      {
                        value: NoDataPolicy.TreatAsZero,
                        label: NoDataPolicy.TreatAsZero,
                      },
                      {
                        value: NoDataPolicy.Trigger,
                        label: NoDataPolicy.Trigger,
                      },
                    ]}
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ) => {
                      props.onChange?.({
                        ...criteriaFilter,
                        metricMonitorOptions: {
                          ...criteriaFilter?.metricMonitorOptions,
                          onNoDataPolicy: value?.toString() as NoDataPolicy,
                        },
                      });
                    }}
                  />
                </div>
              </FoldedSection>
            </div>
          )}

        <div className="mt-3 -mr-2 w-full flex justify-end">
          <Button
            title={isMetricOnly ? "Delete Rule" : "Delete Filter"}
            buttonStyle={ButtonStyleType.DANGER_OUTLINE}
            icon={IconProp.Trash}
            buttonSize={ButtonSize.Small}
            onClick={() => {
              props.onDelete?.();
            }}
          />
        </div>
      </div>
      {criteriaFilter?.checkOn === CheckOn.JavaScriptExpression ? (
        <div className="mt-1 text-sm text-gray-500 underline">
          <Link
            to={Route.fromString("/docs/monitor/javascript-expression")}
            openInNewTab={true}
          >
            <p>
              {translator.translateText(
                "Read documentation for using JavaScript expressions here.",
              )}
            </p>
          </Link>{" "}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default CriteriaFilterElement;
