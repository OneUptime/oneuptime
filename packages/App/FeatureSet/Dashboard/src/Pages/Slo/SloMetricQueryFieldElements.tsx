import MetricType from "Common/Models/DatabaseModels/MetricType";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  CustomElementProps,
  FieldFooterProps,
} from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Input from "Common/UI/Components/Input/Input";
import RadioButtons, {
  RadioButton,
} from "Common/UI/Components/RadioButtons/GroupRadioButtons";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  SLO_METRIC_FILTER_MAX_LENGTH,
  SLO_METRIC_NAME_MAX_LENGTH,
  SloMetricKind,
  SloMetricQueryConfig,
  SloMetricQueryPart,
} from "Common/Utils/Slo/SloMetricSli";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  appendSloAttributeFilterSuggestion,
  getSloMetricKindHint,
  loadSloMetricMetadata,
  loadSloMetricPointTypesByName,
  loadSloMetricTypes,
  partitionSloMetricNames,
  PartitionedSloMetricNames,
  readSloMetricType,
  searchSloMetricTypes,
  readSloMetricConfigInForm,
  setSloMetricPartElement,
  setSloRequestFilterFooter,
  SLO_ATTRIBUTE_SUGGESTIONS_LABEL,
  SLO_METRIC_BUCKET_BOUNDARIES_LABEL,
  SLO_METRIC_FIELD_PLACEHOLDERS,
  SLO_METRIC_GAUGES_HIDDEN_ONE,
  SLO_METRIC_GAUGES_HIDDEN_OTHER,
  SLO_METRIC_KIND_CHOICES,
  SLO_METRIC_UNIT_TEMPLATE,
  SLO_REQUEST_FILTER_ATTRIBUTE_SUGGESTIONS,
  SloMetricMetadata,
  SloMetricPartElement,
  SloRequestFilterFooterElement,
} from "./SloMetricQueryFields";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";

/*
 * The controls of a Metric SLO's metric fields (SloMetricQueryFields, #8445):
 * the project's metrics to pick from, the kind's choices, and the inputs of
 * the good condition, the good value (with the metric's unit under it) and
 * the filter. The fields are React-free, so they can be read where there is
 * no browser; loading this module hands them these controls. The pages that
 * show the SLO form - the SLO list's and a service's create forms, and
 * Settings - load it.
 */

type SloValues = FormValues<ServiceLevelObjective>;

const useSloMetricTypes: () => Array<MetricType> | null =
  (): Array<MetricType> | null => {
    const [metricTypes, setMetricTypes] = useState<Array<MetricType> | null>(
      null,
    );

    useEffect(() => {
      let isCurrent: boolean = true;

      loadSloMetricTypes()
        .then((loaded: Array<MetricType>) => {
          if (isCurrent) {
            setMetricTypes(loaded);
          }
        })
        .catch(() => {
          if (isCurrent) {
            setMetricTypes([]);
          }
        });

      return () => {
        isCurrent = false;
      };
    }, []);

    return metricTypes;
  };

// How long the picker waits after a key before it searches the server.
const SLO_METRIC_SEARCH_DEBOUNCE_MS: number = 250;

/*
 * The metrics what is typed into the picker names, from the server
 * (#10646): debounced, the newest answer winning, nothing asked for an
 * empty box. The picker offers them beside the first 500 it read.
 */
const useSloMetricSearch: () => {
  found: Array<MetricType>;
  onSearchTextChange: (text: string) => void;
} = (): {
  found: Array<MetricType>;
  onSearchTextChange: (text: string) => void;
} => {
  const [found, setFound] = useState<Array<MetricType>>([]);
  const timerRef: MutableRefObject<number | null> = useRef<number | null>(null);
  const sequenceRef: MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  return {
    found: found,
    onSearchTextChange: (text: string): void => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }

      if (!text.trim()) {
        return;
      }

      const sequence: number = ++sequenceRef.current;

      timerRef.current = window.setTimeout(() => {
        void searchSloMetricTypes(text).then((metrics: Array<MetricType>) => {
          if (sequence === sequenceRef.current) {
            setFound(metrics);
          }
        });
      }, SLO_METRIC_SEARCH_DEBOUNCE_MS);
    },
  };
};

/*
 * The metric of the name the form holds, read by it when the first 500 do
 * not have it (#10646): its unit is said under a histogram's value.
 */
const useHeldSloMetricType: (data: {
  name: string;
  metricTypes: Array<MetricType> | null;
}) => MetricType | undefined = (data: {
  name: string;
  metricTypes: Array<MetricType> | null;
}): MetricType | undefined => {
  const [held, setHeld] = useState<MetricType | undefined>(undefined);
  const isKnown: boolean = (data.metricTypes || []).some(
    (metricType: MetricType): boolean => {
      return metricType.name === data.name;
    },
  );
  const isRead: boolean = data.metricTypes !== null;

  useEffect(() => {
    let isCurrent: boolean = true;

    if (!data.name || !isRead || isKnown) {
      setHeld(undefined);
      return;
    }

    void readSloMetricType(data.name).then((metric: MetricType | null) => {
      if (isCurrent) {
        setHeld(metric || undefined);
      }
    });

    return () => {
      isCurrent = false;
    };
  }, [data.name, isKnown, isRead]);

  return held;
};

interface SloMetricNamePickerProps {
  value: string;
  // The kind of events the form counts it as, for what is said under it.
  kind?: SloMetricKind | undefined;
  onChange: (metricName: string) => void;
  error?: string | undefined;
  ariaLabelledby?: string | undefined;
  ariaDescribedby?: string | undefined;
}

const useSloMetricPointTypes: () => Record<string, string> = (): Record<
  string,
  string
> => {
  const [pointTypes, setPointTypes] = useState<Record<string, string>>({});

  useEffect(() => {
    let isCurrent: boolean = true;

    loadSloMetricPointTypesByName()
      .then((loaded: Record<string, string>) => {
        if (isCurrent) {
          setPointTypes(loaded);
        }
      })
      .catch(() => {
        if (isCurrent) {
          setPointTypes({});
        }
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  return pointTypes;
};

const useSloMetricMetadata: (metricName: string) => SloMetricMetadata = (
  metricName: string,
): SloMetricMetadata => {
  const [metadata, setMetadata] = useState<SloMetricMetadata>({
    metricPointType: null,
    explicitBounds: [],
    attributeKeys: [],
  });

  useEffect(() => {
    let isCurrent: boolean = true;

    setMetadata({
      metricPointType: null,
      explicitBounds: [],
      attributeKeys: [],
    });

    if (!metricName.trim()) {
      return;
    }

    loadSloMetricMetadata(metricName)
      .then((loaded: SloMetricMetadata): void => {
        if (isCurrent) {
          setMetadata(loaded);
        }
      })
      .catch((): void => {
        // Not known: keep empty metadata.
      });

    return () => {
      isCurrent = false;
    };
  }, [metricName]);

  return metadata;
};

export const SLO_METRIC_GAUGES_FILTERED_TEST_ID: string =
  "slo-metric-gauges-filtered";
export const SLO_METRIC_BUCKET_BOUNDARIES_TEST_ID: string =
  "slo-metric-bucket-boundaries";
export const SLO_METRIC_ATTRIBUTE_SUGGESTIONS_TEST_ID: string =
  "slo-metric-attribute-suggestions";
export const SLO_REQUEST_ATTRIBUTE_SUGGESTIONS_TEST_ID: string =
  "slo-request-attribute-suggestions";

/*
 * The project's metrics to pick from, searchable; known incompatible Gauge
 * metrics are filtered out before selection (#11676) while a typed metric name
 * not ingested yet stays creatable.
 */
export const SloMetricNamePicker: FunctionComponent<
  SloMetricNamePickerProps
> = (props: SloMetricNamePickerProps): ReactElement => {
  const translator: Translator = useTranslator();
  const metricTypes: Array<MetricType> | null = useSloMetricTypes();
  const pointTypesByName: Record<string, string> = useSloMetricPointTypes();
  const search: {
    found: Array<MetricType>;
    onSearchTextChange: (text: string) => void;
  } = useSloMetricSearch();

  // The first 500, and what the search found past them.
  const allNames: Array<string> = Array.from(
    new Set<string>(
      [...(metricTypes || []), ...search.found]
        .map((metricType: MetricType): string => {
          return metricType.name || "";
        })
        .filter((name: string): boolean => {
          return Boolean(name) && !name.toLowerCase().startsWith("oneuptime.");
        }),
    ),
  );

  const partitioned: PartitionedSloMetricNames = partitionSloMetricNames({
    names: allNames,
    pointTypesByName: pointTypesByName,
    currentValue: props.value,
  });
  const names: Array<string> = [...partitioned.selectableNames];

  if (props.value && !names.includes(props.value)) {
    names.unshift(props.value);
  }

  // A metric's name as the telemetry sent it: drawn as written, never looked up.
  const options: Array<DropdownOption> = names.map(
    (name: string): DropdownOption => {
      return { label: name, value: name, isUserContent: true };
    },
  );

  const selected: DropdownOption | undefined = options.find(
    (option: DropdownOption): boolean => {
      return option.value === props.value;
    },
  );

  return (
    <div>
      <Dropdown
        options={options}
        value={selected}
        onChange={(
          value: DropdownValue | Array<DropdownValue> | null,
        ): void => {
          props.onChange(
            typeof value === "string"
              ? value.slice(0, SLO_METRIC_NAME_MAX_LENGTH)
              : "",
          );
        }}
        isCreatable={true}
        isClearable={true}
        isLoading={metricTypes === null}
        onSearchTextChange={search.onSearchTextChange}
        placeholder={translator.translateText(
          SLO_METRIC_FIELD_PLACEHOLDERS[SloMetricQueryPart.MetricName],
        )}
        isPlaceholderTranslated={true}
        error={props.error}
        ariaLabelledby={props.ariaLabelledby}
        ariaDescribedby={props.ariaDescribedby}
        dataTestId="slo-metric-name"
      />
      {partitioned.excludedGaugeCount > 0 && (
        <p
          className="mt-1.5 text-xs text-gray-500"
          data-testid={SLO_METRIC_GAUGES_FILTERED_TEST_ID}
        >
          {translator.translatePlural(
            {
              one: SLO_METRIC_GAUGES_HIDDEN_ONE,
              other: SLO_METRIC_GAUGES_HIDDEN_OTHER,
            },
            partitioned.excludedGaugeCount,
          )}
        </p>
      )}
      <SloMetricKindHint metricName={props.value} kind={props.kind} />
    </div>
  );
};

interface SloMetricKindHintProps {
  metricName: string;
  // The kind of events the form counts it as, once one is chosen.
  kind?: SloMetricKind | undefined;
}

export const SLO_METRIC_GAUGE_HINT_TEST_ID: string = "slo-metric-gauge";

/*
 * What the picked metric is, when it is a kind of metric an SLO cannot
 * count (#10027): a gauge - every cloud metric OneUptime reads is one - is
 * a level read now and then, with no events in it, and an SLO on one would
 * wait for its events for ever. Said under the picker as the metric is
 * picked, from its newest point; nothing for a counter, a histogram, or a
 * metric with no point yet.
 */
export const SloMetricKindHint: FunctionComponent<SloMetricKindHintProps> = (
  props: SloMetricKindHintProps,
): ReactElement | null => {
  const translator: Translator = useTranslator();
  const metadata: SloMetricMetadata = useSloMetricMetadata(props.metricName);

  const hint: string | null = getSloMetricKindHint(
    metadata.metricPointType,
    props.kind,
  );

  if (!hint) {
    return null;
  }

  return (
    <p
      className="mt-1.5 flex items-start gap-1.5 text-sm text-amber-700"
      data-testid={SLO_METRIC_GAUGE_HINT_TEST_ID}
    >
      <Icon
        icon={IconProp.Alert}
        className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-500"
      />
      <span className="min-w-0">{translator.translateText(hint) || hint}</span>
    </p>
  );
};

interface SloMetricUnitHintProps {
  metricName: string;
}

// "In s, the metric's unit." under a histogram's value, when the metric has a unit.
export const SloMetricUnitHint: FunctionComponent<SloMetricUnitHintProps> = (
  props: SloMetricUnitHintProps,
): ReactElement | null => {
  const translator: Translator = useTranslator();
  const metricTypes: Array<MetricType> | null = useSloMetricTypes();
  const heldMetricType: MetricType | undefined = useHeldSloMetricType({
    name: props.metricName,
    metricTypes: metricTypes,
  });

  const unit: string =
    (
      (metricTypes || []).find((metricType: MetricType): boolean => {
        return metricType.name === props.metricName;
      }) || heldMetricType
    )?.unit || "";

  if (!unit.trim()) {
    return null;
  }

  return (
    <p className="mt-1 text-sm text-gray-500" data-testid="slo-metric-unit">
      {translator.translateTemplate(
        SLO_METRIC_UNIT_TEMPLATE,
        { unit: unit.trim() },
        { setsValuesApart: true },
      )}
    </p>
  );
};

const MAX_DISPLAYED_SUGGESTION_KEYS: number = 8;

interface SloAttributeSuggestionsProps {
  attributeKeys: ReadonlyArray<string>;
  onPickAttributeKey: (key: string) => void;
  dataTestId: string;
}

const SloAttributeSuggestions: FunctionComponent<
  SloAttributeSuggestionsProps
> = (props: SloAttributeSuggestionsProps): ReactElement | null => {
  const translator: Translator = useTranslator();
  const keys: ReadonlyArray<string> = props.attributeKeys.slice(
    0,
    MAX_DISPLAYED_SUGGESTION_KEYS,
  );

  if (keys.length === 0) {
    return null;
  }

  return (
    <div
      className="mt-1.5 flex flex-wrap items-center gap-1.5"
      data-testid={props.dataTestId}
    >
      <span className="text-xs text-gray-500">
        {translator.translateText(SLO_ATTRIBUTE_SUGGESTIONS_LABEL)}
      </span>
      {keys.map((key: string): ReactElement => {
        return (
          <button
            key={key}
            type="button"
            onClick={(): void => {
              props.onPickAttributeKey(key);
            }}
            className="rounded-md border border-gray-200 bg-gray-50 px-2 py-0.5 font-mono text-xs text-gray-700 transition-colors hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700"
          >
            {`@${key}:`}
          </button>
        );
      })}
    </div>
  );
};

interface SloMetricFilterInputProps {
  part: SloMetricQueryPart.GoodFilter | SloMetricQueryPart.Filter;
  metricName: string;
  value: string;
  onChange: (text: string) => void;
  error?: string | undefined;
  ariaLabelledby?: string | undefined;
  ariaDescribedby?: string | undefined;
}

// The good condition's and the filter's input, with observed metric attribute suggestions.
const SloMetricFilterInput: FunctionComponent<SloMetricFilterInputProps> = (
  props: SloMetricFilterInputProps,
): ReactElement => {
  const metadata: SloMetricMetadata = useSloMetricMetadata(props.metricName);

  return (
    <div>
      <Input
        value={props.value}
        onChange={(text: string): void => {
          props.onChange(text);
        }}
        placeholder={SLO_METRIC_FIELD_PLACEHOLDERS[props.part]}
        isPlaceholderIdentifier={true}
        readsLeftToRight={true}
        disableSpellCheck={true}
        maxLength={SLO_METRIC_FILTER_MAX_LENGTH}
        error={props.error}
        ariaLabelledby={props.ariaLabelledby}
        ariaDescribedby={props.ariaDescribedby}
        dataTestId={`slo-metric-${props.part}`}
      />
      <SloAttributeSuggestions
        attributeKeys={metadata.attributeKeys}
        dataTestId={SLO_METRIC_ATTRIBUTE_SUGGESTIONS_TEST_ID}
        onPickAttributeKey={(key: string): void => {
          props.onChange(
            appendSloAttributeFilterSuggestion(props.value, key).slice(
              0,
              SLO_METRIC_FILTER_MAX_LENGTH,
            ),
          );
        }}
      />
    </div>
  );
};

// How good events are told apart: a counter by a condition, or a histogram by a value.
const drawKindPart: (
  values: SloValues,
  props: CustomElementProps,
) => ReactElement = (
  values: SloValues,
  props: CustomElementProps,
): ReactElement => {
  const translator: Translator = getGlobalTranslator();
  const radioButtons: Array<RadioButton> = SLO_METRIC_KIND_CHOICES.map(
    (choice: {
      kind: SloMetricKind;
      title: string;
      description: string;
    }): RadioButton => {
      return {
        value: choice.kind,
        title: translator.translateText(choice.title) || choice.title,
        description:
          translator.translateText(choice.description) || choice.description,
      };
    },
  );

  return (
    <RadioButtons
      options={radioButtons}
      initialValue={readSloMetricConfigInForm(values).kind}
      onChange={(kind: string): void => {
        props.onChange?.(kind);
      }}
      error={props.error}
      ariaLabelledby={props.ariaLabelledby}
      ariaDescribedby={props.ariaDescribedby}
      dataTestId="slo-metric-kind"
    />
  );
};

interface SloMetricGoodAtOrUnderFieldProps {
  metricName: string;
  value: number | string | undefined;
  onChange: (value: number | string | undefined) => void;
  error?: string | undefined;
  ariaLabelledby?: string | undefined;
  ariaDescribedby?: string | undefined;
}

// A histogram's good value, with its unit and observed explicit bucket boundaries (#11676).
export const SloMetricGoodAtOrUnderField: FunctionComponent<
  SloMetricGoodAtOrUnderFieldProps
> = (props: SloMetricGoodAtOrUnderFieldProps): ReactElement => {
  const translator: Translator = useTranslator();
  const metadata: SloMetricMetadata = useSloMetricMetadata(props.metricName);

  return (
    <div>
      <Input
        value={
          props.value === undefined || props.value === null
            ? ""
            : String(props.value)
        }
        onChange={(text: string): void => {
          const trimmed: string = text.trim();
          const number: number = Number(trimmed);

          props.onChange(
            trimmed === ""
              ? undefined
              : Number.isFinite(number)
                ? number
                : trimmed,
          );
        }}
        placeholder={
          SLO_METRIC_FIELD_PLACEHOLDERS[SloMetricQueryPart.GoodAtOrUnder]
        }
        isPlaceholderIdentifier={true}
        inputMode="decimal"
        error={props.error}
        ariaLabelledby={props.ariaLabelledby}
        ariaDescribedby={props.ariaDescribedby}
        dataTestId="slo-metric-goodAtOrUnder"
      />
      <SloMetricUnitHint metricName={props.metricName} />
      {metadata.explicitBounds.length > 0 && (
        <div
          className="mt-2 flex flex-wrap items-center gap-1.5"
          data-testid={SLO_METRIC_BUCKET_BOUNDARIES_TEST_ID}
        >
          <span className="text-xs text-gray-500">
            {translator.translateText(SLO_METRIC_BUCKET_BOUNDARIES_LABEL)}
          </span>
          {metadata.explicitBounds.map((bound: number): ReactElement => {
            const isSelected: boolean =
              props.value !== undefined &&
              props.value !== null &&
              props.value !== "" &&
              Number(props.value) === bound;

            return (
              <button
                key={bound}
                type="button"
                aria-pressed={isSelected}
                onClick={(): void => {
                  props.onChange(bound);
                }}
                className={
                  isSelected
                    ? "rounded-md border border-indigo-500 bg-indigo-50 px-2 py-0.5 font-mono text-xs font-medium text-indigo-700"
                    : "rounded-md border border-gray-200 bg-gray-50 px-2 py-0.5 font-mono text-xs text-gray-700 transition-colors hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700"
                }
              >
                {String(bound)}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
};

export const drawSloMetricPart: SloMetricPartElement = (
  part: SloMetricQueryPart,
  values: SloValues,
  props: CustomElementProps,
): ReactElement => {
  const config: Partial<SloMetricQueryConfig> =
    readSloMetricConfigInForm(values);

  switch (part) {
    case SloMetricQueryPart.MetricName:
      return (
        <SloMetricNamePicker
          value={String(config.metricName || "")}
          kind={config.kind}
          onChange={(metricName: string): void => {
            props.onChange?.(metricName);
          }}
          error={props.error}
          ariaLabelledby={props.ariaLabelledby}
          ariaDescribedby={props.ariaDescribedby}
        />
      );
    case SloMetricQueryPart.Kind:
      return drawKindPart(values, props);
    case SloMetricQueryPart.GoodAtOrUnder:
      return (
        <SloMetricGoodAtOrUnderField
          metricName={String(config.metricName || "")}
          value={config.goodAtOrUnder}
          onChange={(value: number | string | undefined): void => {
            props.onChange?.(value);
          }}
          error={props.error}
          ariaLabelledby={props.ariaLabelledby}
          ariaDescribedby={props.ariaDescribedby}
        />
      );
    case SloMetricQueryPart.GoodFilter:
    case SloMetricQueryPart.Filter:
      return (
        <SloMetricFilterInput
          part={part}
          metricName={String(config.metricName || "")}
          value={String(config[part] || "")}
          onChange={(text: string): void => {
            props.onChange?.(text);
          }}
          error={props.error}
          ariaLabelledby={props.ariaLabelledby}
          ariaDescribedby={props.ariaDescribedby}
        />
      );
  }
};

export const drawSloRequestFilterFooter: SloRequestFilterFooterElement = (
  values: SloValues,
  footer?: FieldFooterProps | undefined,
): ReactElement => {
  const currentFilter: string = String(values.requestFilter || "");

  return (
    <SloAttributeSuggestions
      attributeKeys={SLO_REQUEST_FILTER_ATTRIBUTE_SUGGESTIONS}
      dataTestId={SLO_REQUEST_ATTRIBUTE_SUGGESTIONS_TEST_ID}
      onPickAttributeKey={(key: string): void => {
        footer?.setValue(
          appendSloAttributeFilterSuggestion(currentFilter, key),
        );
      }}
    />
  );
};

setSloMetricPartElement(drawSloMetricPart);
setSloRequestFilterFooter(drawSloRequestFilterFooter);
