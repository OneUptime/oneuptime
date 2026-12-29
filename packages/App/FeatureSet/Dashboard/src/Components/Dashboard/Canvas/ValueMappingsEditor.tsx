import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
  DashboardValueMappings,
} from "Common/Types/Dashboard/DashboardValueMapping";
import {
  changeValueMappingMatch,
  doValueMappingsOverlap,
  getNextValueMapping,
  isValueMappingMatchSet,
} from "Common/Utils/Dashboard/ValueMappings";
import { readTableThresholdNumber } from "Common/Utils/Dashboard/TableThresholds";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import ColorPicker from "Common/UI/Components/Forms/Fields/ColorPicker";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import DraggableRows, { moveRow } from "./DraggableRows";
import SettingNumberInput from "./SettingNumberInput";

export interface ComponentProps {
  // What is stored: undefined for none.
  value: DashboardValueMappings | undefined;
  // Undefined takes the last one away.
  onChange: (value: DashboardValueMappings | undefined) => void;
  // The unit the numbers are typed in, after each: "%".
  unit?: string | undefined;
  /*
   * The value is words - a label, a status - so one is typed as text. A
   * range is still two numbers: a label's "503" is in 500 to 599.
   */
  isTextValue?: boolean | undefined;
  // What the test ids end with, where a page has several of these lists.
  testIdSuffix?: string | undefined;
}

export const VALUE_MAPPINGS_EDITOR_TEST_ID: string = "value-mappings-editor";
export const VALUE_MAPPING_ROW_TEST_ID: string = "value-mapping-row";

const MATCH_OPTIONS: ReadonlyArray<DropdownOption> = [
  {
    value: DashboardValueMappingMatch.Value,
    label: translationKey("Value"),
  },
  {
    // "Range" alone is a time range in most languages.
    value: DashboardValueMappingMatch.Range,
    label: translationKey("Range (of values)"),
  },
  {
    value: DashboardValueMappingMatch.NoData,
    label: translationKey("No data"),
  },
];

const readMatch: (value: unknown) => DashboardValueMappingMatch = (
  value: unknown,
): DashboardValueMappingMatch => {
  return value === DashboardValueMappingMatch.Range ||
    value === DashboardValueMappingMatch.NoData
    ? value
    : DashboardValueMappingMatch.Value;
};

/*
 * A field of a row has no margins of its own, so the row's fields sit on
 * one line.
 */
const FIELD_CLASS_NAME: string = "relative w-full rounded-md shadow-sm";

/*
 * The words and the color a widget, or a table's column, shows for its
 * values (issues #22006, #16498): one line a mapping - what it is about, the
 * value or the range, the text and the color - and an Add under them. On a
 * tablet and a phone each takes three lines, a rule between one and the
 * next.
 *
 * The first in the list that fits a value is the one shown
 * (Utils/Dashboard/ValueMappings), so they are put in order by their grips.
 * Most lists have no value that fits two of them: the settings say what
 * their order does once one does.
 *
 * What a mapping does shows in the widget's preview above the settings, so a
 * line only says what it still needs.
 */
const ValueMappingsEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const mappings: Array<DashboardValueMapping> = Array.isArray(
    props.value?.mappings,
  )
    ? props.value?.mappings || []
    : [];
  const suffix: string = props.testIdSuffix ? `-${props.testIdSuffix}` : "";

  /*
   * A row's own key: taking a row out must not hand its fields, and what is
   * half typed in them, to the next one.
   */
  const nextKeyRef: MutableRefObject<number> = useRef<number>(0);
  const makeKeys: (count: number) => Array<number> = (
    count: number,
  ): Array<number> => {
    return Array.from({ length: count }, (): number => {
      nextKeyRef.current += 1;
      return nextKeyRef.current;
    });
  };
  const [rowKeys, setRowKeys] = useState<Array<number>>(() => {
    return makeKeys(mappings.length);
  });

  // Mappings put there from outside the list: as many keys as rows.
  useEffect(() => {
    if (rowKeys.length !== mappings.length) {
      setRowKeys(makeKeys(mappings.length));
    }
  }, [mappings.length]);

  const write: (next: Array<DashboardValueMapping>) => void = (
    next: Array<DashboardValueMapping>,
  ): void => {
    if (next.length === 0) {
      props.onChange(undefined);
      return;
    }

    props.onChange({
      mappings: next,
      ...(props.value?.isValueShown === true ? { isValueShown: true } : {}),
    });
  };

  const writeAt: (index: number, mapping: DashboardValueMapping) => void = (
    index: number,
    mapping: DashboardValueMapping,
  ): void => {
    const next: Array<DashboardValueMapping> = [...mappings];
    next[index] = mapping;
    write(next);
  };

  // One setting of a mapping, taken off it when it is cleared.
  const writeSetting: <K extends keyof DashboardValueMapping>(
    index: number,
    key: K,
    value: DashboardValueMapping[K] | undefined,
  ) => void = <K extends keyof DashboardValueMapping>(
    index: number,
    key: K,
    value: DashboardValueMapping[K] | undefined,
  ): void => {
    const mapping: DashboardValueMapping = { ...mappings[index]! };

    if (value === undefined || value === "") {
      delete mapping[key];
    } else {
      mapping[key] = value;
    }

    writeAt(index, mapping);
  };

  // What a mapping is called, for its grip: its words, or what it is about.
  const getRowName: (index: number) => string | undefined = (
    index: number,
  ): string | undefined => {
    const mapping: DashboardValueMapping = mappings[index]!;
    const match: DashboardValueMappingMatch = readMatch(mapping.match);
    const text: string = String(mapping.text ?? "").trim();

    if (text || match === DashboardValueMappingMatch.NoData) {
      return text || translator.translateText("No data");
    }

    return match === DashboardValueMappingMatch.Range
      ? isValueMappingMatchSet({ ...mapping, match })
        ? `${mapping.from ?? ""}–${mapping.to ?? ""}`
        : undefined
      : String(mapping.value ?? "") || undefined;
  };

  const renderMatch: (
    mapping: DashboardValueMapping,
    index: number,
  ) => ReactElement = (
    mapping: DashboardValueMapping,
    index: number,
  ): ReactElement => {
    const match: DashboardValueMappingMatch = readMatch(mapping.match);

    if (match === DashboardValueMappingMatch.NoData) {
      return <></>;
    }

    const unit: ReactElement = props.unit ? (
      <span className="max-w-[4rem] flex-none truncate text-xs text-gray-500">
        {props.unit}
      </span>
    ) : (
      <></>
    );

    if (match === DashboardValueMappingMatch.Range) {
      return (
        <div className="flex items-center gap-1.5">
          <div className="min-w-0 flex-1">
            <SettingNumberInput
              value={readTableThresholdNumber(mapping.from)}
              placeholder="Min"
              ariaLabel={translator.translateText("Minimum")}
              dataTestId={`value-mapping-from-${index}${suffix}`}
              outerDivClassName={FIELD_CLASS_NAME}
              onChange={(value: number | undefined): void => {
                writeSetting(index, "from", value);
              }}
            />
          </div>
          <span className="flex-none text-xs text-gray-500">
            {translator.translateText("to")}
          </span>
          <div className="min-w-0 flex-1">
            <SettingNumberInput
              value={readTableThresholdNumber(mapping.to)}
              placeholder="Max"
              ariaLabel={translator.translateText("Maximum")}
              dataTestId={`value-mapping-to-${index}${suffix}`}
              outerDivClassName={FIELD_CLASS_NAME}
              onChange={(value: number | undefined): void => {
                writeSetting(index, "to", value);
              }}
            />
          </div>
          {unit}
        </div>
      );
    }

    if (props.isTextValue) {
      return (
        <Input
          type={InputType.TEXT}
          value={mapping.value === undefined ? "" : String(mapping.value)}
          placeholder="Value"
          ariaLabel={translator.translateText("Value")}
          dataTestId={`value-mapping-value-${index}${suffix}`}
          outerDivClassName={FIELD_CLASS_NAME}
          onChange={(value: string): void => {
            writeSetting(index, "value", value);
          }}
        />
      );
    }

    return (
      <div className="flex items-center gap-1.5">
        <div className="min-w-0 flex-1">
          <SettingNumberInput
            value={readTableThresholdNumber(mapping.value)}
            placeholder="Value"
            ariaLabel={translator.translateText("Value")}
            dataTestId={`value-mapping-value-${index}${suffix}`}
            outerDivClassName={FIELD_CLASS_NAME}
            onChange={(value: number | undefined): void => {
              writeSetting(
                index,
                "value",
                value === undefined ? undefined : String(value),
              );
            }}
          />
        </div>
        {unit}
      </div>
    );
  };

  const renderRow: (
    index: number,
    grip: ReactElement | null,
  ) => ReactElement = (
    index: number,
    grip: ReactElement | null,
  ): ReactElement => {
    const mapping: DashboardValueMapping = mappings[index]!;
    const match: DashboardValueMappingMatch = readMatch(mapping.match);
    const saysNothing: boolean =
      isValueMappingMatchSet({ ...mapping, match }) &&
      !mapping.text?.trim() &&
      !mapping.color;

    return (
      <div
        className={`py-3 lg:py-1 ${
          index > 0 ? "border-t border-gray-200 lg:border-t-0" : ""
        }`}
        data-testid={VALUE_MAPPING_ROW_TEST_ID}
        data-match={match}
      >
        <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] items-center gap-2 lg:grid-cols-[12.5rem_minmax(0,1.3fr)_minmax(0,1fr)_8.5rem_auto]">
          <div className="col-span-2 flex items-center gap-1.5 lg:col-span-1">
            {grip}
            <Dropdown
              options={[...MATCH_OPTIONS]}
              value={MATCH_OPTIONS.find((option: DropdownOption): boolean => {
                return option.value === match;
              })}
              isClearable={false}
              className={`min-w-0 flex-1 ${FIELD_CLASS_NAME}`}
              ariaLabel="Applies to"
              dataTestId={`value-mapping-match-${index}${suffix}`}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                writeAt(
                  index,
                  changeValueMappingMatch(
                    { ...mapping, match },
                    readMatch(value),
                  ),
                );
              }}
            />
          </div>
          <div
            className={`col-span-3 row-start-2 lg:col-span-1 lg:col-start-2 lg:row-start-1 ${
              match === DashboardValueMappingMatch.NoData
                ? "hidden lg:block"
                : ""
            }`}
          >
            {renderMatch(mapping, index)}
          </div>
          <div className="col-start-1 row-start-3 lg:col-start-3 lg:row-start-1">
            <Input
              type={InputType.TEXT}
              value={mapping.text === undefined ? "" : String(mapping.text)}
              placeholder={
                match === DashboardValueMappingMatch.NoData ? "No data" : "Text"
              }
              ariaLabel={translator.translateText("Text")}
              dataTestId={`value-mapping-text-${index}${suffix}`}
              outerDivClassName={FIELD_CLASS_NAME}
              onChange={(value: string): void => {
                writeSetting(index, "text", value);
              }}
            />
          </div>
          <div className="col-span-2 col-start-2 row-start-3 lg:col-span-1 lg:col-start-4 lg:row-start-1">
            <ColorPicker
              layout="compact"
              dataTestId={`value-mapping-color-${index}${suffix}`}
              placeholder="No color"
              value={mapping.color || ""}
              onChange={(color: Color | null): void => {
                writeSetting(index, "color", color?.toString());
              }}
            />
          </div>
          <div className="col-start-3 row-start-1 lg:col-start-5">
            <Button
              title="Remove"
              buttonStyle={ButtonStyleType.ICON}
              icon={IconProp.Trash}
              dataTestId={`value-mapping-remove-${index}${suffix}`}
              onClick={(): void => {
                setRowKeys((keys: Array<number>): Array<number> => {
                  return keys.filter((_key: number, at: number): boolean => {
                    return at !== index;
                  });
                });
                write(
                  mappings.filter(
                    (_mapping: DashboardValueMapping, at: number): boolean => {
                      return at !== index;
                    },
                  ),
                );
              }}
            />
          </div>
        </div>
        {saysNothing ? (
          <p
            className="mt-1 text-xs text-gray-500"
            data-testid={`value-mapping-incomplete-${index}${suffix}`}
          >
            {translator.translateText("Add a text or a color to show.")}
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const hasText: boolean = mappings.some(
    (mapping: DashboardValueMapping): boolean => {
      return (
        Boolean(mapping.text) &&
        mapping.match !== DashboardValueMappingMatch.NoData
      );
    },
  );

  return (
    <div data-testid={`${VALUE_MAPPINGS_EDITOR_TEST_ID}${suffix}`}>
      <div className={mappings.length > 0 ? "mb-3" : ""}>
        <DraggableRows
          rowKeys={mappings.map(
            (_mapping: DashboardValueMapping, index: number): string => {
              return String(rowKeys[index] ?? `row-${index}`);
            },
          )}
          getRowName={getRowName}
          renderRow={renderRow}
          onMove={(from: number, to: number): void => {
            setRowKeys((keys: Array<number>): Array<number> => {
              return moveRow(keys, from, to);
            });
            write(moveRow(mappings, from, to));
          }}
          className="-mx-2 -my-3 lg:-my-1"
          rowClassName="px-2"
        />
      </div>
      {doValueMappingsOverlap(mappings) ? (
        <p
          className="mb-3 text-xs text-gray-500"
          data-testid={`value-mapping-order${suffix}`}
        >
          {translator.translateText(
            "When two fit the same value, the first in the list wins.",
          )}
        </p>
      ) : (
        <></>
      )}
      <Button
        title="Add Value Mapping"
        icon={IconProp.Add}
        buttonSize={ButtonSize.Small}
        buttonStyle={ButtonStyleType.OUTLINE}
        dataTestId={`value-mapping-add${suffix}`}
        onClick={(): void => {
          setRowKeys((keys: Array<number>): Array<number> => {
            return [...keys, ...makeKeys(1)];
          });
          write([...mappings, getNextValueMapping(mappings)]);
        }}
      />
      {hasText ? (
        <div className="mt-4">
          <Toggle
            title="Show the value beside its text"
            value={props.value?.isValueShown === true}
            dataTestId={`value-mapping-show-value${suffix}`}
            onChange={(isValueShown: boolean): void => {
              props.onChange({
                mappings,
                ...(isValueShown ? { isValueShown: true } : {}),
              });
            }}
          />
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default ValueMappingsEditor;
