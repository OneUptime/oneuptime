import Button, { ButtonSize, ButtonStyleType } from "../Button/Button";
import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import Input, { InputType } from "../Input/Input";
import Dictionary from "../../../Types/Dictionary";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import IconProp from "../../../Types/Icon/IconProp";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import AutocompleteTextInput from "../AutocompleteTextInput/AutocompleteTextInput";
import FieldLabelElement from "../Forms/Fields/FieldLabel";
import {
  DICTIONARY_FILTER_OPERATOR_OPTIONS,
  DictionaryEntryValue,
  DictionaryFilterOperator,
  DictionaryFilterOperatorOption,
  buildDictionaryValue,
  detectOperatorFromValue,
  getOperatorOption,
} from "./DictionaryFilterOperator";
import {
  translateNamedAction,
  Translator,
  translationKey,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { ValueType } from "./DictionaryValueType";

// The kinds of value a row holds, read from here as ever.
export { ValueType };

export interface ComponentProps {
  onChange?: undefined | ((value: Dictionary<DictionaryEntryValue>) => void);
  initialValue?: Dictionary<DictionaryEntryValue>;
  keyPlaceholder?: string;
  valuePlaceholder?: string;
  addButtonSuffix?: string | undefined;
  valueTypes?: Array<ValueType>; // by default it'll be Text
  keys?: Array<string> | undefined;
  valueSuggestions?: Record<string, Array<string>> | undefined;
  onKeySelected?: ((key: string) => void) | undefined;
  isLoadingKeys?: boolean | undefined;
  loadingValueKeys?: Array<string> | undefined;
  /*
   * Called (with the row's key and the current value text) as the user
   * types in the value input, so the parent can fetch refined value
   * suggestions server-side. Debouncing is the parent's responsibility.
   */
  onValueSearch?: ((key: string, searchText: string) => void) | undefined;
  /*
   * When true, render an operator dropdown (=, !=, contains, etc.)
   * between the key and value inputs. Defaults to false for backwards
   * compatibility with simple key/value forms.
   */
  enableOperators?: boolean | undefined;
  /*
   * Draws the value box of a Text row in place of the default text input -
   * the workflow builder puts its value picker there, so a header can be set
   * from an earlier step or a variable. Rows with an operator that takes a
   * list keep the list control.
   */
  renderTextValueInput?:
    | ((args: {
        value: string;
        onChange: (value: string) => void;
        placeholder?: string | undefined;
        rowIndex: number;
      }) => ReactElement)
    | undefined;
  /*
   * The rows shown to be read, not changed - a workflow step opened by
   * someone who may not change it (Workflow/ArgumentsForm): no Add, no
   * Delete beside a row, and no way to clear a row's type or comparison.
   * With no rows, "None" stands where Add would be, as a read-only list of
   * people says it (PeopleList). The boxes themselves are the caller's to
   * hold still: a disabled fieldset around the rows does that.
   */
  readOnly?: boolean | undefined;
  /*
   * Rows that share a key all apply (#12631). A metric's attribute filters
   * read `@k:a* @k:*b` as two conditions on one key: an array, which the
   * analytics compiler reads element by element. With this, a stored array
   * is drawn as one row each, and rows on one key go out as that array, a
   * plain value among them as an equality. Without it, a later row on a key
   * replaces an earlier one, as it always has.
   */
  joinsRowsOnOneKey?: boolean | undefined;
}

// What a read-only dictionary with no rows says (readOnly).
export const DICTIONARY_NO_ROWS_TEXT: string = translationKey("None");

/*
 * A FILTER ROW WITH AN OPERATOR, LAID OUT BY THE ROOM IT HAS.
 *
 * The operator used to sit in a fifth of the row (120px at least), behind
 * a clear button: "matches" and "does not match" both read "matc..." in
 * English and "stim..." in German, so a filter and its opposite looked the
 * same, and every operator worded in another language was cut (#7282).
 * On a phone the key and the value were 65px boxes, and a list value's
 * chips broke one letter a line.
 *
 * The rows hold the room they are drawn in (a container, not the window:
 * the metric explorer, a monitor's criteria and a dashboard widget's
 * settings each give the list a different width). With room for it, a row
 * is one line: the key, an operator box wide enough for the longest
 * operator any language writes (Russian's "не равно ни одному из"), the
 * type when there is a choice of one, the value, and Delete. With less, it
 * is two lines: the key, the operator and Delete, then the type and the
 * value under them. On a phone each field takes the row's width under the
 * one before it, with Delete beside the key. While a row takes more than
 * one line, a line between rows says where each filter ends.
 */
export const DICTIONARY_OPERATOR_ROWS_CLASS_NAME: string =
  "[container-type:inline-size]";

export interface DictionaryOperatorRowClassNames {
  // The row: its grid, and the line above it while it takes more than one.
  row: string;
  // Each field's place in the row's grid.
  key: string;
  operator: string;
  type: string;
  value: string;
  // Delete: beside the key, or at the end of the line.
  delete: string;
}

/*
 * The classes of a filter row with an operator. A row with a choice of
 * type has one more box to fit, so it goes onto one line only with more
 * room (54rem, not 44rem). The type box holds the longest one-word type any
 * language writes (Russian's "Логический") and German's "Boolescher Wert"
 * on two lines, never "Booles...". The value has more room than the key: a
 * list value's chips sit beside its own clear and open buttons, and a chip
 * that ran out of room broke "productio" / "n".
 *
 * The two-line layout's range ends where the one-line layout's starts, so
 * the two never apply at once and their order in the style sheet does not
 * matter.
 */
export const getDictionaryOperatorRowClassNames: (
  hasTypeChoice: boolean,
) => DictionaryOperatorRowClassNames = (
  hasTypeChoice: boolean,
): DictionaryOperatorRowClassNames => {
  const twoLines: string = hasTypeChoice
    ? "[@container(min-width:36rem)_and_(max-width:53.99rem)]"
    : "[@container(min-width:36rem)_and_(max-width:43.99rem)]";
  const oneLine: string = hasTypeChoice
    ? "[@container(min-width:54rem)]"
    : "[@container(min-width:44rem)]";

  if (hasTypeChoice) {
    return {
      row: [
        "mb-4 grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-2 gap-y-3",
        "border-t border-gray-100 pt-4 first:border-t-0 first:pt-0 last:mb-0",
        `${twoLines}:grid-cols-[9.5rem_minmax(0,1fr)_14rem_auto]`,
        `${oneLine}:grid-cols-[minmax(0,1fr)_14rem_9.5rem_minmax(0,1.5fr)_auto]`,
        `${oneLine}:gap-y-0 ${oneLine}:border-t-0 ${oneLine}:pt-0`,
      ].join(" "),
      key: `col-start-1 row-start-1 min-w-0 ${twoLines}:col-span-2`,
      operator: [
        "col-start-1 min-w-0",
        `${twoLines}:col-start-3 ${twoLines}:row-start-1`,
        `${oneLine}:col-start-auto`,
      ].join(" "),
      type: [
        "col-start-1 min-w-0",
        `${twoLines}:row-start-2`,
        `${oneLine}:col-start-auto`,
      ].join(" "),
      value: [
        "col-start-1 min-w-0",
        `${twoLines}:col-start-2 ${twoLines}:col-span-2 ${twoLines}:row-start-2`,
        `${oneLine}:col-start-auto`,
      ].join(" "),
      delete: [
        "col-start-2 row-start-1 flex flex-col justify-end pt-6",
        `${twoLines}:col-start-4`,
        `${oneLine}:col-start-auto ${oneLine}:row-start-auto`,
      ].join(" "),
    };
  }

  return {
    row: [
      "mb-4 grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-2 gap-y-3",
      "border-t border-gray-100 pt-4 first:border-t-0 first:pt-0 last:mb-0",
      `${twoLines}:grid-cols-[minmax(0,1fr)_14rem_auto]`,
      `${oneLine}:grid-cols-[minmax(0,1fr)_14rem_minmax(0,1.25fr)_auto]`,
      `${oneLine}:gap-y-0 ${oneLine}:border-t-0 ${oneLine}:pt-0`,
    ].join(" "),
    key: "col-start-1 row-start-1 min-w-0",
    operator: [
      "col-start-1 min-w-0",
      `${twoLines}:col-start-2 ${twoLines}:row-start-1`,
      `${oneLine}:col-start-auto`,
    ].join(" "),
    // Never drawn: a row without a choice of type has no type box.
    type: "col-start-1 min-w-0",
    value: [
      "col-start-1 min-w-0",
      `${twoLines}:col-span-2 ${twoLines}:row-start-2`,
      `${oneLine}:col-start-auto`,
    ].join(" "),
    delete: [
      "col-start-2 row-start-1 flex flex-col justify-end pt-6",
      `${twoLines}:col-start-3`,
      `${oneLine}:col-start-auto ${oneLine}:row-start-auto`,
    ].join(" "),
  };
};

interface Item {
  key: string;
  value: string | number | boolean | Array<string>;
  type: ValueType;
  operator: DictionaryFilterOperator;
}

const DictionaryForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isReadOnly: boolean = Boolean(props.readOnly);
  const valueTypes: Array<ValueType> =
    props.valueTypes && props.valueTypes.length > 0
      ? props.valueTypes
      : [ValueType.Text];
  const dropdownOptionsForValueTypes: Array<DropdownOption> = valueTypes.map(
    (valueType: ValueType) => {
      return {
        label: valueType,
        value: valueType,
      };
    },
  );

  const [data, setData] = useState<Array<Item>>([]);
  const [isInitialValueSet, setIsInitialValueSet] = useState<boolean>(false);

  type UpdateDataFunction = (json: Dictionary<DictionaryEntryValue>) => void;

  const updateData: UpdateDataFunction = (
    json: Dictionary<DictionaryEntryValue>,
  ): void => {
    type ToItemFunction = (
      key: string,
      rawEntry: DictionaryEntryValue | undefined,
    ) => Item;

    const toItem: ToItemFunction = (
      key: string,
      rawEntry: DictionaryEntryValue | undefined,
    ): Item => {
      // check if the value type is in data

      const valueTypeInData: ValueType | undefined = data.find((item: Item) => {
        return item.key === key;
      })?.type;

      let valueType: ValueType = valueTypeInData || ValueType.Text;

      if (!valueTypeInData) {
        if (typeof rawEntry === "number") {
          valueType = ValueType.Number;
        }

        if (typeof rawEntry === "boolean") {
          valueType = ValueType.Boolean;
        }
      }

      const detected: {
        operator: DictionaryFilterOperator;
        rawValue: string;
        rawValues?: Array<string> | undefined;
      } = detectOperatorFromValue(rawEntry);

      /*
       * Restore typed values (number/boolean/array) for the form input from
       * the stringified raw representation when the column type allows.
       */
      let restoredValue: string | number | boolean | Array<string> =
        detected.rawValue;
      if (getOperatorOption(detected.operator).expectsMultiValue) {
        restoredValue = detected.rawValues ?? [];
      } else if (valueType === ValueType.Number && detected.rawValue !== "") {
        const parsed: number = Number(detected.rawValue);
        restoredValue = isNaN(parsed) ? detected.rawValue : parsed;
      } else if (valueType === ValueType.Boolean) {
        if (typeof rawEntry === "boolean") {
          restoredValue = rawEntry;
        } else if (detected.rawValue.toLowerCase() === "true") {
          restoredValue = true;
        } else if (detected.rawValue.toLowerCase() === "false") {
          restoredValue = false;
        }
      }

      return {
        key: key,
        value: restoredValue,
        type: valueType,
        operator: detected.operator,
      };
    };

    const newData: Array<Item> = Object.keys(json).flatMap(
      (key: string): Array<Item> => {
        const rawEntry: unknown = json[key];

        // Several filters on one key: a row each (joinsRowsOnOneKey).
        if (props.joinsRowsOnOneKey && Array.isArray(rawEntry)) {
          return rawEntry.map((element: unknown): Item => {
            return toItem(key, element as DictionaryEntryValue);
          });
        }

        return [toItem(key, rawEntry as DictionaryEntryValue | undefined)];
      },
    );

    setData(newData);
  };

  useEffect(() => {
    if (
      props.initialValue &&
      !isInitialValueSet &&
      Object.keys(props.initialValue).length > 0
    ) {
      setIsInitialValueSet(true);
      updateData(props.initialValue);
    }
  }, [props.initialValue]);

  type OnDataChangeFunction = (data: Array<Item>) => void;

  const onDataChange: OnDataChangeFunction = (data: Array<Item>): void => {
    const result: Dictionary<DictionaryEntryValue> = {};
    // Each key's values in row order, while rows on one key join.
    const valuesByKey: Map<string, Array<DictionaryEntryValue>> = new Map();

    type PutFunction = (key: string, value: DictionaryEntryValue) => void;

    const put: PutFunction = (
      key: string,
      value: DictionaryEntryValue,
    ): void => {
      if (!props.joinsRowsOnOneKey) {
        result[key] = value;
        return;
      }

      const values: Array<DictionaryEntryValue> = valuesByKey.get(key) || [];
      values.push(value);
      valuesByKey.set(key, values);
    };

    data.forEach((item: Item) => {
      /*
       * Non-text types skip the operator system — the existing
       * numeric/boolean inputs always represent equality.
       */
      if (item.type === ValueType.Number) {
        /*
         * An empty number box is a row the user is still filling in, not a
         * filter for "". Leaving the key out of the result keeps it out of the
         * query until an actual number is typed — which is what the value
         * input used to achieve by deleting the row outright.
         */
        if (typeof item.value !== "number" || isNaN(item.value)) {
          return;
        }
        put(item.key, item.value);
        return;
      }
      if (item.type === ValueType.Boolean) {
        put(item.key, item.value as boolean);
        return;
      }

      const operatorOption: DictionaryFilterOperatorOption = getOperatorOption(
        item.operator,
      );
      if (operatorOption.hidesValueInput) {
        put(
          item.key,
          buildDictionaryValue({
            operator: item.operator,
            rawValue: "",
          }),
        );
        return;
      }
      if (operatorOption.expectsMultiValue) {
        put(
          item.key,
          buildDictionaryValue({
            operator: item.operator,
            rawValue: "",
            rawValues: Array.isArray(item.value)
              ? (item.value as Array<string>)
              : [],
          }),
        );
        return;
      }
      put(
        item.key,
        buildDictionaryValue({
          operator: item.operator,
          rawValue: String(item.value ?? ""),
        }),
      );
    });
    /*
     * One row on a key is that row's value; several are every one of them,
     * a plain value among them as an equality (the compiler reads an array
     * only when each element is an operator). The form's value type has no
     * array in it, so the list goes out under it.
     */
    for (const [key, values] of valuesByKey) {
      result[key] =
        values.length === 1
          ? values[0]!
          : (values.map((value: DictionaryEntryValue): DictionaryEntryValue => {
              return typeof value === "string" ||
                typeof value === "number" ||
                typeof value === "boolean"
                ? new EqualTo<string>(String(value))
                : value;
            }) as unknown as DictionaryEntryValue);
    }
    if (props.onChange) {
      props.onChange(result);
    }
  };

  const trueDropdownOption: DropdownOption = {
    label: "True",
    value: "True",
  };

  const falseDropdownOption: DropdownOption = {
    label: "False",
    value: "False",
  };

  const getDefaultValueForType: (
    type: ValueType,
  ) => string | number | boolean = (type: ValueType) => {
    if (type === ValueType.Boolean) {
      return true;
    }

    return "";
  };

  type ValueSuggestionsForFunction = (key: string) => Array<string> | undefined;

  const valueSuggestionsFor: ValueSuggestionsForFunction = (
    key: string,
  ): Array<string> | undefined => {
    return key ? props.valueSuggestions?.[key] : undefined;
  };

  const operatorDropdownOptions: Array<DropdownOption> =
    DICTIONARY_FILTER_OPERATOR_OPTIONS.map(
      (option: DictionaryFilterOperatorOption) => {
        return {
          label: option.symbol,
          value: option.operator,
        };
      },
    );

  const showOperatorSelector: boolean = Boolean(props.enableOperators);
  const operatorRowClassNames: DictionaryOperatorRowClassNames =
    getDictionaryOperatorRowClassNames(valueTypes.length > 1);

  return (
    <div>
      <div
        className={
          showOperatorSelector ? DICTIONARY_OPERATOR_ROWS_CLASS_NAME : undefined
        }
      >
        {data.map((item: Item, index: number) => {
          const operatorOption: DictionaryFilterOperatorOption =
            getOperatorOption(item.operator);
          const hideValueInput: boolean = Boolean(
            showOperatorSelector && operatorOption.hidesValueInput,
          );
          const valueColumnClass: string = showOperatorSelector
            ? operatorRowClassNames.value
            : "ml-1 w-1/2";
          const keyColumnClass: string = showOperatorSelector
            ? operatorRowClassNames.key
            : "mr-1 w-1/2";
          const rowClassName: string = showOperatorSelector
            ? operatorRowClassNames.row
            : "flex items-start mb-4 last:mb-0";

          return (
            <div
              key={index}
              className={rowClassName}
              data-testid="dictionary-row"
            >
              <div className={keyColumnClass}>
                <div className="mb-1">
                  <FieldLabelElement
                    title="Key"
                    required={true}
                    hideOptionalLabel={true}
                    className="block text-xs text-gray-500 font-normal flex justify-between"
                  />
                </div>
                <AutocompleteTextInput
                  value={item.key}
                  placeholder={props.keyPlaceholder}
                  ariaLabel={translator.translateText("Key") || "Key"}
                  suggestions={props.keys}
                  isLoadingSuggestions={props.isLoadingKeys}
                  loadingMessage="Loading attributes..."
                  onChange={(value: string) => {
                    const newData: Array<Item> = [...data];
                    newData[index]!.key = value;
                    setData(newData);
                    onDataChange(newData);

                    // If this key matches one of the known keys, notify parent to fetch values
                    if (props.onKeySelected && props.keys?.includes(value)) {
                      props.onKeySelected(value);
                    }
                  }}
                />
              </div>

              {showOperatorSelector ? (
                <div className={operatorRowClassNames.operator}>
                  <div className="mb-1">
                    <FieldLabelElement
                      title="Operator"
                      required={true}
                      hideOptionalLabel={true}
                      className="block text-xs text-gray-500 font-normal flex justify-between"
                    />
                  </div>
                  <Dropdown
                    value={operatorDropdownOptions.find(
                      (option: DropdownOption) => {
                        return option.value === item.operator;
                      },
                    )}
                    options={operatorDropdownOptions}
                    isMultiSelect={false}
                    disabled={isReadOnly}
                    ariaLabel="Operator"
                    dataTestId="dictionary-operator"
                    /*
                     * A filter always compares somehow: clearing the
                     * operator only put "=" back. And an operator is shown
                     * whole, on a second line if its box is narrow, never
                     * cut to "matc..." beside "does...".
                     */
                    isClearable={false}
                    wrapsPickedValue={true}
                    onChange={(
                      selectedOption:
                        | DropdownValue
                        | Array<DropdownValue>
                        | null,
                    ) => {
                      const newOperator: DictionaryFilterOperator =
                        (selectedOption as DictionaryFilterOperator) ||
                        DictionaryFilterOperator.EqualTo;
                      const newOperatorOption: DictionaryFilterOperatorOption =
                        getOperatorOption(newOperator);
                      const newData: Array<Item> = [...data];
                      newData[index]!.operator = newOperator;
                      /*
                       * Reset the value when the input shape changes so we
                       * don't ship a stale scalar where an array is expected
                       * (or vice versa). Value-less operators clear to "".
                       */
                      if (newOperatorOption.hidesValueInput) {
                        newData[index]!.value = "";
                      } else if (
                        newOperatorOption.expectsMultiValue &&
                        !Array.isArray(newData[index]!.value)
                      ) {
                        newData[index]!.value = [];
                      } else if (
                        !newOperatorOption.expectsMultiValue &&
                        Array.isArray(newData[index]!.value)
                      ) {
                        newData[index]!.value = "";
                      }
                      setData(newData);
                      onDataChange(newData);
                    }}
                  />
                </div>
              ) : (
                <div className="mr-1 ml-1 flex items-center justify-center pt-8">
                  <span className="text-slate-500 text-2xl leading-none">
                    =
                  </span>
                </div>
              )}
              {valueTypes.length > 1 && (
                <div
                  className={
                    showOperatorSelector
                      ? operatorRowClassNames.type
                      : "ml-1 w-1/2"
                  }
                >
                  <div className="mb-1">
                    <FieldLabelElement
                      title="Type"
                      hideOptionalLabel={true}
                      required={true}
                      className="block text-xs text-gray-500 font-normal flex justify-between"
                    />
                  </div>
                  <Dropdown
                    value={dropdownOptionsForValueTypes.find(
                      (dropdownOption: DropdownOption) => {
                        return dropdownOption.value === item.type;
                      },
                    )}
                    options={dropdownOptionsForValueTypes}
                    isMultiSelect={false}
                    disabled={isReadOnly}
                    ariaLabel="Type"
                    /*
                     * A value always has a type: clearing it only put Text
                     * back. A long type is shown whole, on a second line.
                     */
                    isClearable={false}
                    wrapsPickedValue={true}
                    onChange={(
                      selectedOption:
                        | DropdownValue
                        | Array<DropdownValue>
                        | null,
                    ) => {
                      const newData: Array<Item> = [...data];
                      const newType: ValueType =
                        (selectedOption as ValueType) || valueTypes[0];
                      newData[index]!.type = newType;
                      newData[index]!.value = getDefaultValueForType(newType);
                      setData(newData);
                      onDataChange(newData);
                    }}
                  />
                </div>
              )}
              <div className={valueColumnClass}>
                <div className="mb-1">
                  <FieldLabelElement
                    title="Value"
                    hideOptionalLabel={true}
                    required={true}
                    className="block text-xs text-gray-500 font-normal flex justify-between"
                  />
                </div>
                {hideValueInput && (
                  <Input
                    value=""
                    placeholder={operatorOption.label}
                    disabled={true}
                    onChange={() => {
                      // no-op — IsEmpty/IsNotEmpty have no value
                    }}
                  />
                )}
                {!hideValueInput &&
                  item.type === ValueType.Text &&
                  operatorOption.expectsMultiValue && (
                    <Dropdown
                      isMultiSelect={true}
                      /*
                       * The options are the values that arrived already: any
                       * other is typed, such as one a monitor waits for.
                       */
                      isCreatable={true}
                      disabled={isReadOnly}
                      placeholder={props.valuePlaceholder}
                      value={(Array.isArray(item.value) ? item.value : []).map(
                        (selectedValue: string) => {
                          return { label: selectedValue, value: selectedValue };
                        },
                      )}
                      options={Array.from(
                        new Set([
                          ...(Array.isArray(item.value)
                            ? (item.value as Array<string>)
                            : []),
                          ...(valueSuggestionsFor(item.key) || []),
                        ]),
                      ).map((optionValue: string) => {
                        return { label: optionValue, value: optionValue };
                      })}
                      onChange={(
                        selectedOption:
                          | DropdownValue
                          | Array<DropdownValue>
                          | null,
                      ) => {
                        const selectedValues: Array<string> = Array.isArray(
                          selectedOption,
                        )
                          ? selectedOption.map((selected: DropdownValue) => {
                              return String(selected);
                            })
                          : selectedOption !== null &&
                              selectedOption !== undefined
                            ? [String(selectedOption)]
                            : [];
                        const newData: Array<Item> = [...data];
                        newData[index]!.value = selectedValues;
                        setData(newData);
                        onDataChange(newData);
                      }}
                    />
                  )}
                {!hideValueInput &&
                  item.type === ValueType.Text &&
                  !operatorOption.expectsMultiValue &&
                  props.renderTextValueInput &&
                  props.renderTextValueInput({
                    value: item.value.toString(),
                    placeholder: props.valuePlaceholder,
                    rowIndex: index,
                    onChange: (value: string) => {
                      const newData: Array<Item> = [...data];
                      newData[index]!.value = value;
                      setData(newData);
                      onDataChange(newData);
                    },
                  })}
                {!hideValueInput &&
                  item.type === ValueType.Text &&
                  !operatorOption.expectsMultiValue &&
                  !props.renderTextValueInput && (
                    <AutocompleteTextInput
                      value={item.value.toString()}
                      placeholder={
                        operatorOption.expectsNumericValue
                          ? "Number"
                          : props.valuePlaceholder
                      }
                      ariaLabel={translator.translateText("Value") || "Value"}
                      suggestions={
                        operatorOption.expectsNumericValue
                          ? undefined
                          : valueSuggestionsFor(item.key)
                      }
                      isLoadingSuggestions={
                        operatorOption.expectsNumericValue
                          ? false
                          : Boolean(
                              item.key &&
                                props.loadingValueKeys?.includes(item.key),
                            )
                      }
                      loadingMessage="Loading values..."
                      onChange={(value: string) => {
                        const newData: Array<Item> = [...data];
                        newData[index]!.value = value;
                        setData(newData);
                        onDataChange(newData);

                        /*
                         * Let the parent refine value suggestions server-side
                         * as the user types. Skip numeric operators — those
                         * have no value suggestions to narrow.
                         */
                        if (
                          props.onValueSearch &&
                          item.key &&
                          !operatorOption.expectsNumericValue
                        ) {
                          props.onValueSearch(item.key, value);
                        }
                      }}
                    />
                  )}

                {!hideValueInput && item.type === ValueType.Number && (
                  <Input
                    value={item.value.toString()}
                    placeholder={props.valuePlaceholder}
                    onChange={(value: string) => {
                      const newData: Array<Item> = [...data];
                      const parsedValue: number = parseInt(value);

                      /*
                       * Emptying the box empties this row's value — it does not
                       * remove the row. `delete` on an array leaves a hole, so
                       * clearing the number silently threw away the filter the
                       * user was in the middle of writing, and the next
                       * `[...data]` materialised that hole as `undefined` and
                       * crashed the whole form on the following render.
                       */
                      newData[index]!.value =
                        value.length > 0 && !isNaN(parsedValue)
                          ? parsedValue
                          : "";

                      setData(newData);
                      onDataChange(newData);
                    }}
                    type={InputType.NUMBER}
                  />
                )}

                {!hideValueInput && item.type === ValueType.Boolean && (
                  <Dropdown
                    value={
                      item.value === true
                        ? trueDropdownOption
                        : falseDropdownOption
                    }
                    options={[trueDropdownOption, falseDropdownOption]}
                    isMultiSelect={false}
                    disabled={isReadOnly}
                    onChange={(
                      selectedOption:
                        | DropdownValue
                        | Array<DropdownValue>
                        | null,
                    ) => {
                      const newData: Array<Item> = [...data];
                      if (selectedOption === "True") {
                        newData[index]!.value = true;
                      }

                      if (selectedOption === "False") {
                        newData[index]!.value = false;
                      }

                      setData(newData);
                      onDataChange(newData);
                    }}
                  />
                )}
              </div>
              {isReadOnly ? (
                <></>
              ) : (
                <div
                  className={
                    showOperatorSelector
                      ? operatorRowClassNames.delete
                      : "ml-1 flex flex-col justify-end pt-6"
                  }
                >
                  <Button
                    dataTestId={`delete-${item.key}`}
                    title="Delete"
                    buttonStyle={ButtonStyleType.ICON}
                    icon={IconProp.Trash}
                    onClick={() => {
                      const newData: Array<Item> = [...data];
                      newData.splice(index, 1);
                      setData(newData);
                      onDataChange(newData);
                    }}
                  />
                </div>
              )}
            </div>
          );
        })}
        {isReadOnly ? (
          data.length === 0 ? (
            <p className="text-sm text-gray-500" data-testid="dictionary-none">
              {translator.translateText(DICTIONARY_NO_ROWS_TEXT)}
            </p>
          ) : (
            <></>
          )
        ) : (
          <div className="mt-4">
            <Button
              title={translateNamedAction(translator, {
                template: "Add {{itemName}}",
                itemName: props.addButtonSuffix || translationKey("Item"),
              })}
              isTitleTranslated={true}
              icon={IconProp.Add}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                setData([
                  ...data,
                  {
                    key: "",
                    value: getDefaultValueForType(valueTypes[0] as ValueType),
                    type: valueTypes[0] as ValueType,
                    operator: DictionaryFilterOperator.EqualTo,
                  },
                ]);
              }}
            />
          </div>
        )}
      </div>
    </div>
  );
};

export default DictionaryForm;
