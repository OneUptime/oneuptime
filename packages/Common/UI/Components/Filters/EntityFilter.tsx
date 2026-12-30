import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import EntityDropdown, {
  EntityDropdownValue,
} from "../EntityDropdown/EntityDropdown";
import FieldType from "../Types/FieldType";
import Filter, { EntityFilterSearch } from "./Types/Filter";
import FilterData from "./Types/FilterData";
import FilterOperator from "./Types/FilterOperator";
import OperatorSelector from "./OperatorSelector";
import GenericObject from "../../../Types/GenericObject";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { getFilterPlaceholder } from "./FilterPlaceholder";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesAll from "../../../Types/BaseDatabase/IncludesAll";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import React, { ReactElement, useEffect, useState } from "react";

export interface ComponentProps<T extends GenericObject> {
  filter: Filter<T>;
  onFilterChanged?: undefined | ((filterData: FilterData<T>) => void);
  filterData: FilterData<T>;
}

type EntityFilterFunction = <T extends GenericObject>(
  props: ComponentProps<T>,
) => ReactElement;

const ENTITY_ARRAY_OPERATORS: Array<FilterOperator> = [
  FilterOperator.HasAnyOf,
  FilterOperator.HasAllOf,
  FilterOperator.HasNoneOf,
  FilterOperator.IsEmpty,
  FilterOperator.IsNotEmpty,
];

const ENTITY_OPERATORS: Array<FilterOperator> = [
  FilterOperator.Is,
  FilterOperator.IsNot,
  FilterOperator.IsEmpty,
  FilterOperator.IsNotEmpty,
];

type EntityState = {
  operator: FilterOperator;
  values: Array<string>;
};

type DetectStateFunction = (rawValue: unknown) => EntityState;

const detectArrayState: DetectStateFunction = (
  rawValue: unknown,
): EntityState => {
  if (rawValue instanceof IncludesAll) {
    return {
      operator: FilterOperator.HasAllOf,
      values: (rawValue.values as Array<string>).map((v: string) => {
        return v.toString();
      }),
    };
  }
  if (rawValue instanceof IncludesNone) {
    return {
      operator: FilterOperator.HasNoneOf,
      values: (rawValue.values as Array<string>).map((v: string) => {
        return v.toString();
      }),
    };
  }
  if (rawValue instanceof Includes) {
    return {
      operator: FilterOperator.HasAnyOf,
      values: (rawValue.values as Array<string>).map((v: string) => {
        return v.toString();
      }),
    };
  }
  if (Array.isArray(rawValue)) {
    return {
      operator: FilterOperator.HasAnyOf,
      values: (rawValue as Array<string>).map((v: string) => {
        return v.toString();
      }),
    };
  }
  if (rawValue instanceof IsNull) {
    return { operator: FilterOperator.IsEmpty, values: [] };
  }
  if (rawValue instanceof NotNull) {
    return { operator: FilterOperator.IsNotEmpty, values: [] };
  }
  return { operator: FilterOperator.HasAnyOf, values: [] };
};

const detectSingleState: DetectStateFunction = (
  rawValue: unknown,
): EntityState => {
  if (rawValue instanceof IsNull) {
    return { operator: FilterOperator.IsEmpty, values: [] };
  }
  if (rawValue instanceof NotNull) {
    return { operator: FilterOperator.IsNotEmpty, values: [] };
  }
  /*
   * The mirror image of `buildSingleValue`'s "is not" case, which encodes the
   * operator as a single-item IncludesNoneOrNull (a single-item IncludesNone
   * in a link or a saved view made before #10581). Without this the dropdown
   * lost the operator (and its value) on every remount — which is every Back
   * navigation and every shared link.
   */
  if (
    rawValue instanceof IncludesNoneOrNull ||
    rawValue instanceof IncludesNone
  ) {
    const values: Array<string> = (rawValue.values || []).map((v: unknown) => {
      return v!.toString();
    });

    return {
      operator: FilterOperator.IsNot,
      values: values.length > 0 ? [values[0] as string] : [],
    };
  }
  if (typeof rawValue === "string" && rawValue) {
    return { operator: FilterOperator.Is, values: [rawValue] };
  }
  return { operator: FilterOperator.Is, values: [] };
};

type BuildValueFunction = (state: EntityState) => unknown;

const buildArrayValue: BuildValueFunction = (state: EntityState): unknown => {
  switch (state.operator) {
    case FilterOperator.HasAllOf:
      return state.values.length > 0
        ? new IncludesAll(state.values)
        : undefined;
    case FilterOperator.HasNoneOf:
      return state.values.length > 0
        ? new IncludesNone(state.values)
        : undefined;
    case FilterOperator.HasAnyOf:
      return state.values.length > 0 ? state.values : undefined;
    case FilterOperator.IsEmpty:
      return new IsNull();
    case FilterOperator.IsNotEmpty:
      return new NotNull();
    default:
      return undefined;
  }
};

const buildSingleValue: BuildValueFunction = (state: EntityState): unknown => {
  switch (state.operator) {
    case FilterOperator.Is:
      return state.values[0] || undefined;
    case FilterOperator.IsNot:
      /*
       * A single-item IncludesNoneOrNull represents "is not": every record
       * not pointing at the value, the ones pointing at none included
       * (#10581) - "Template is not X" is the monitors linked to another
       * template and the ones linked to none. A plain IncludesNone (`NOT
       * IN`) dropped those. "Is not empty" leaves them out.
       */
      return state.values[0]
        ? new IncludesNoneOrNull([state.values[0]])
        : undefined;
    case FilterOperator.IsEmpty:
      return new IsNull();
    case FilterOperator.IsNotEmpty:
      return new NotNull();
    default:
      return undefined;
  }
};

/*
 * A filter that takes several values of a column that holds one
 * (Filter.isMultiSelect): "is" is any of them, "is not" none of them.
 */
const detectSeveralState: DetectStateFunction = (
  rawValue: unknown,
): EntityState => {
  const isNoneOf: boolean =
    rawValue instanceof IncludesNoneOrNull || rawValue instanceof IncludesNone;

  if (
    !isNoneOf &&
    !(rawValue instanceof Includes) &&
    !Array.isArray(rawValue)
  ) {
    return detectSingleState(rawValue);
  }

  const values: Array<unknown> = Array.isArray(rawValue)
    ? rawValue
    : (rawValue as Includes).values;

  return {
    operator: isNoneOf ? FilterOperator.IsNot : FilterOperator.Is,
    values: values.map((value: unknown): string => {
      return String(value);
    }),
  };
};

const buildSeveralValue: BuildValueFunction = (state: EntityState): unknown => {
  if (state.operator === FilterOperator.Is && state.values.length > 0) {
    return state.values;
  }

  if (state.operator === FilterOperator.IsNot && state.values.length > 0) {
    return new IncludesNoneOrNull(state.values);
  }

  // Nothing picked, or "is empty": as with a single value.
  return buildSingleValue(state);
};

type ToFilterValuesFunction = (
  value: DropdownValue | Array<DropdownValue> | null,
) => Array<string>;

// What a picker handed back, as the filter's values.
const toFilterValues: ToFilterValuesFunction = (
  value: DropdownValue | Array<DropdownValue> | null,
): Array<string> => {
  if (value === null || value === undefined || value === "") {
    return [];
  }

  return (Array.isArray(value) ? value : [value])
    .map((entry: DropdownValue): string => {
      return entry.toString();
    })
    .filter((entry: string): boolean => {
      return entry !== "";
    });
};

interface ControlsProps<T extends GenericObject> extends ComponentProps<T> {
  // The filter's options: the controls are only drawn once it has them.
  options: Array<DropdownOption>;
}

type EntityFilterControlsFunction = <T extends GenericObject>(
  props: ControlsProps<T>,
) => ReactElement;

// An entity filter's controls. EntityFilter below decides whether to draw them.
const EntityFilterControls: EntityFilterControlsFunction = <
  T extends GenericObject,
>(
  props: ControlsProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const filter: Filter<T> = props.filter;

  /*
   * An entity filter picks how its values match (any of, none of, empty);
   * a dropdown filter whose choices are searched on the server holds its
   * values as a dropdown does - one, or any of several - with no such
   * choice (#10764).
   */
  const hasOperators: boolean =
    filter.type === FieldType.Entity || filter.type === FieldType.EntityArray;
  const isArray: boolean =
    filter.type === FieldType.EntityArray ||
    filter.type === FieldType.MultiSelectDropdown;
  // Several values, of a column that holds one.
  const isSeveral: boolean = !isArray && Boolean(filter.isMultiSelect);
  const detectState: DetectStateFunction = isArray
    ? detectArrayState
    : isSeveral
      ? detectSeveralState
      : detectSingleState;
  const buildValue: BuildValueFunction = isArray
    ? buildArrayValue
    : isSeveral
      ? buildSeveralValue
      : buildSingleValue;
  const detectedState: EntityState = detectState(props.filterData[filter.key]);

  /*
   * Hold the operator locally so the user's choice persists even when no
   * values are selected yet (otherwise `buildArrayValue` would return
   * undefined, filterData wouldn't carry the operator, and the next render
   * would reset back to the default).
   */
  const [localOperator, setLocalOperator] = useState<FilterOperator>(
    detectedState.operator,
  );

  /*
   * When the external filter data changes and can unambiguously tell us
   * which operator it represents, sync local state.
   */
  useEffect(() => {
    const raw: unknown = props.filterData[filter.key];
    if (raw !== undefined && raw !== null) {
      setLocalOperator(detectedState.operator);
    }
    /*
     * Intentionally only re-run when the underlying filter data reference
     * changes — not on every detectedState re-computation.
     */
  }, [props.filterData[filter.key]]);

  const operator: FilterOperator = localOperator;
  const state: EntityState = { ...detectedState, operator };

  const valuelessOperator: boolean =
    operator === FilterOperator.IsEmpty ||
    operator === FilterOperator.IsNotEmpty;

  const dropdownValues: Array<DropdownOption> = props.options.filter(
    (option: DropdownOption) => {
      return state.values.includes(option.value.toString());
    },
  );

  const search: EntityFilterSearch | undefined = filter.entitySearch;

  /*
   * A filter that searches the server holds every value it was given, each
   * named where the list read its name (the options) - one it has not read
   * is read by its id by the picker itself, never dropped or shown blank.
   */
  const heldValues: Array<DropdownOption | string> = state.values.map(
    (value: string): DropdownOption | string => {
      return (
        props.options.find((option: DropdownOption): boolean => {
          return option.value.toString() === value;
        }) || value
      );
    },
  );

  type ApplyFunction = (nextState: EntityState) => void;

  const apply: ApplyFunction = (nextState: EntityState): void => {
    if (!filter.key) {
      return;
    }
    setLocalOperator(nextState.operator);
    const next: FilterData<T> = { ...props.filterData };
    const built: unknown = buildValue(nextState);
    if (built === undefined) {
      delete next[filter.key];
    } else {
      next[filter.key] = built as any;
    }
    props.onFilterChanged?.(next);
  };

  return (
    <div className="flex gap-2 items-start">
      {hasOperators && (
        <OperatorSelector
          value={operator}
          options={
            filter.operators ||
            (isArray ? ENTITY_ARRAY_OPERATORS : ENTITY_OPERATORS)
          }
          onChange={(nextOperator: FilterOperator) => {
            apply({ ...state, operator: nextOperator });
          }}
        />
      )}
      {!valuelessOperator && search && (
        <div className="flex-1 min-w-0" data-testid="entity-filter-search">
          <EntityDropdown
            modelType={search.modelType}
            modelAPI={search.modelAPI}
            labelField={search.labelField}
            valueField={search.valueField}
            descriptionField={search.descriptionField}
            query={search.query}
            notFoundLabel={search.notFoundLabel}
            /*
             * A filter lists archived values too: the records that have
             * one stay findable by it (ArchivedValuePicker).
             */
            listsArchivedValues={true}
            marksArchivedRecords={search.marksArchivedRecords}
            options={props.options}
            value={heldValues as EntityDropdownValue}
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              apply({ ...state, values: toFilterValues(value) });
            }}
            isMultiSelect={isArray || isSeveral}
            ariaLabel={getFilterPlaceholder(translator, filter.title)}
            placeholder={getFilterPlaceholder(translator, filter.title)}
            // "Filter by {{field}}", in the reader's words here.
            isPlaceholderTranslated={true}
            className="relative w-full"
          />
        </div>
      )}
      {!valuelessOperator && !search && (
        <div className="flex-1 min-w-0">
          <Dropdown
            options={props.options}
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              apply({ ...state, values: toFilterValues(value) });
            }}
            value={dropdownValues}
            isMultiSelect={isArray || isSeveral}
            placeholder={getFilterPlaceholder(translator, filter.title)}
            // "Filter by {{field}}", in the reader's words here.
            isPlaceholderTranslated={true}
            className="relative rounded-md w-full overflow-visible"
          />
        </div>
      )}
    </div>
  );
};

/*
 * FiltersForm draws every filter component in each of its rows, and each one
 * draws nothing for a filter it does not own. An entity filter also draws
 * nothing until its options are there. Those checks call no hook, so they
 * live in this wrapper and the hooks in EntityFilterControls: a row whose
 * filter changes type, or whose options arrive, mounts the controls instead
 * of changing how many hooks one component calls. See DateFilter for the
 * crash that a check below a hook caused.
 */
const EntityFilter: EntityFilterFunction = <T extends GenericObject>(
  props: ComponentProps<T>,
): ReactElement => {
  /*
   * A dropdown filter whose choices are records searched on the server (a
   * telemetry list's Service filter, #10764) is drawn here too, and never
   * by DropdownFilter, which offers only the options it is handed.
   */
  const isSearchedDropdown: boolean =
    (props.filter.type === FieldType.Dropdown ||
      props.filter.type === FieldType.MultiSelectDropdown) &&
    Boolean(props.filter.entitySearch);

  if (
    props.filter.type !== FieldType.Entity &&
    props.filter.type !== FieldType.EntityArray &&
    !isSearchedDropdown
  ) {
    return <></>;
  }

  /*
   * A filter that searches the server needs no options to be drawn: it
   * searches as it is typed in, and reads what it holds by its ids.
   */
  if (!props.filter.filterDropdownOptions && !props.filter.entitySearch) {
    return <></>;
  }

  return (
    <EntityFilterControls<T>
      {...props}
      options={props.filter.filterDropdownOptions || []}
    />
  );
};

export default EntityFilter;
