import React, {
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import LayeredPopover from "../Tooltip/LayeredPopover";
import Dropdown, {
  DROPDOWN_LOADING_MESSAGE,
  DropdownOption,
  DropdownValue,
  getDropdownNoOptionsMessage,
} from "../Dropdown/Dropdown";
import {
  findDropdownOption,
  getNamedDropdownOption,
  getTranslatedDropdownOption,
  readPickedDropdownValue,
} from "../Dropdown/DropdownChoices";
import DashboardVariable, {
  DashboardVariableType,
  DashboardVariableOption,
} from "../../../Types/Dashboard/DashboardVariable";
import { isDashboardResourceScope } from "../../../Types/Dashboard/DashboardResourceScope";
import { getDashboardResourceScopeAllLabel } from "./DashboardResourceScopeWords";

export interface VariableValueChange {
  selectedValue?: string | undefined;
  selectedValues?: Array<string> | undefined;
}

export interface ComponentProps {
  variable: DashboardVariable;
  dynamicOptions?: Array<string> | undefined;
  isLoadingOptions?: boolean | undefined;
  // What is typed into the picker: it may be a part of a value not read yet.
  onSearchTextChange?: ((text: string) => void) | undefined;
  // The values that hold it are on their way.
  isSearchingOptions?: boolean | undefined;
  onVariableValueChange: (
    variableId: string,
    change: VariableValueChange,
  ) => void;
}

// A list of more choices than these has a field to search them.
const OPTION_SEARCH_THRESHOLD: number = 8;

const MultiSelectPopover: FunctionComponent<{
  options: Array<DashboardVariableOption>;
  selected: Array<string>;
  label: string;
  isLoading: boolean;
  isSearching: boolean;
  // What nothing picked means: "All", or "All hosts" for a kind's variable.
  allLabel: string;
  maxSelections?: number | undefined;
  unavailableLabel?: string | undefined;
  onSearchTextChange?: ((text: string) => void) | undefined;
  onChange: (next: Array<string>) => void;
}> = ({
  options,
  selected,
  label,
  isLoading,
  isSearching,
  allLabel,
  maxSelections,
  unavailableLabel,
  onSearchTextChange,
  onChange,
}: {
  options: Array<DashboardVariableOption>;
  selected: Array<string>;
  label: string;
  isLoading: boolean;
  isSearching: boolean;
  allLabel: string;
  maxSelections?: number | undefined;
  unavailableLabel?: string | undefined;
  onSearchTextChange?: ((text: string) => void) | undefined;
  onChange: (next: Array<string>) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const [open, setOpen] = useState<boolean>(false);
  const [searchText, setSearchText] = useState<string>("");
  const buttonRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);

  const selectedText: string = translator.translatePlural(
    { one: "{{count}} selected", other: "{{count}} selected" },
    selected.length,
  );
  const buttonText: string =
    selected.length === 0
      ? isLoading
        ? translator.translateText("Loading…") || "Loading…"
        : allLabel
      : selected.length === 1
        ? options.find((option: DashboardVariableOption) => {
            return option.value === selected[0];
          })?.label ||
          unavailableLabel ||
          (selected[0] as string)
        : selectedText;

  const search: (text: string) => void = (text: string): void => {
    setSearchText(text);
    onSearchTextChange?.(text);
  };

  const show: (isShown: boolean) => void = (isShown: boolean): void => {
    setOpen(isShown);
    search("");
  };

  /*
   * The list may lack a picked value: one from a link, or one that is not
   * among the first by name. It comes first, so that it can be taken back.
   */
  const unlisted: Array<string> = unavailableLabel
    ? []
    : selected.filter((value: string) => {
        return !options.some((option: DashboardVariableOption) => {
          return option.value === value;
        });
      });
  const searchTerm: string = searchText.trim().toLowerCase();
  const shownOptions: Array<DashboardVariableOption> = [
    ...unlisted.map((value: string): DashboardVariableOption => {
      return { label: value, value };
    }),
    ...options,
  ].filter((option: DashboardVariableOption) => {
    return option.label.toLowerCase().includes(searchTerm);
  });

  const toggle: (value: string) => void = (value: string): void => {
    if (selected.includes(value)) {
      onChange(
        selected.filter((v: string) => {
          return v !== value;
        }),
      );
    } else {
      onChange([...selected, value]);
    }
  };

  return (
    <div className="relative">
      <button
        ref={buttonRef}
        type="button"
        className="text-xs border border-gray-200 rounded-md px-2.5 py-1.5 bg-white text-gray-700 hover:bg-gray-50 focus:outline-none focus:ring-2 focus:ring-blue-100 focus:border-blue-300 transition-colors flex items-center gap-1"
        disabled={isLoading}
        onClick={() => {
          show(!open);
        }}
        title={label}
        aria-label={`${label}: ${buttonText}`}
        aria-expanded={open}
      >
        <span className="truncate max-w-[10rem]">{buttonText}</span>
        <span aria-hidden="true" className="text-gray-400">
          ▾
        </span>
      </button>
      {open && (
        <LayeredPopover
          anchorRef={buttonRef}
          align="end"
          gap={4}
          onClose={() => {
            show(false);
          }}
        >
          <div className="w-56 max-w-[calc(100vw-1rem)] max-h-72 overflow-auto rounded-md border border-gray-200 bg-white shadow-lg py-1">
            <div className="sticky top-0 bg-white">
              <div className="flex items-center justify-between px-3 py-1.5 border-b border-gray-100 text-xs text-gray-500">
                <span>{selectedText}</span>
                <button
                  type="button"
                  className={`text-blue-600 ${getHandDrawnButtonStateClassName({
                    isLocked: selected.length === 0,
                    hoverClassName: "hover:underline",
                  })}`}
                  disabled={selected.length === 0}
                  onClick={() => {
                    onChange([]);
                  }}
                >
                  {translator.translateText("Clear")}
                </button>
              </div>
              {options.length > OPTION_SEARCH_THRESHOLD && (
                <div className="px-3 py-1.5 border-b border-gray-100">
                  <input
                    data-unsaved-changes-ignore
                    type="text"
                    aria-label={translator.translateText("Search values")}
                    placeholder={translator.translateText("Search values")}
                    className="block w-full text-xs border border-gray-200 rounded-md px-2 py-1 bg-white text-gray-700 focus:outline-none focus:ring-2 focus:ring-blue-100 focus:border-blue-300 transition-colors"
                    value={searchText}
                    onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                      search(e.target.value);
                    }}
                  />
                </div>
              )}
            </div>
            {maxSelections !== undefined &&
              selected.length >= maxSelections && (
                <p className="px-3 py-1 text-xs text-gray-500">
                  {translator.translatePlural(
                    {
                      one: "Choose up to {{count}} label.",
                      other: "Choose up to {{count}} labels.",
                    },
                    maxSelections,
                  )}
                </p>
              )}
            {shownOptions.map((option: DashboardVariableOption) => {
              const checked: boolean = selected.includes(option.value);
              return (
                <label
                  key={option.value}
                  className="flex items-center gap-2 px-3 py-1.5 text-xs text-gray-700 hover:bg-gray-50 cursor-pointer"
                >
                  <input
                    type="checkbox"
                    className="h-3.5 w-3.5"
                    checked={checked}
                    disabled={
                      !checked &&
                      maxSelections !== undefined &&
                      selected.length >= maxSelections
                    }
                    onChange={() => {
                      toggle(option.value);
                    }}
                  />
                  <span className="truncate">{option.label}</span>
                </label>
              );
            })}
            {(isSearching || shownOptions.length === 0) && (
              <div className="px-3 py-2 text-xs text-gray-500">
                {translator.translateText(
                  isLoading || isSearching
                    ? DROPDOWN_LOADING_MESSAGE
                    : getDropdownNoOptionsMessage(searchText),
                )}
              </div>
            )}
          </div>
        </LayeredPopover>
      )}
    </div>
  );
};

const DashboardVariableControl: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { variable } = props;
  const isTelemetryAttribute: boolean =
    variable.type === DashboardVariableType.TelemetryAttribute;
  const isCustomList: boolean =
    variable.type === DashboardVariableType.CustomList ||
    Boolean(variable.customListValues);

  const customListOptions: Array<string> = variable.customListValues
    ? variable.customListValues.split(",").map((v: string) => {
        return v.trim();
      })
    : [];

  const isProjectLabel: boolean =
    variable.type === DashboardVariableType.ProjectLabel;
  const options: Array<DashboardVariableOption> = isProjectLabel
    ? variable.labelOptions || []
    : (isTelemetryAttribute
        ? props.dynamicOptions || []
        : customListOptions
      ).map((value: string) => {
        return { label: value, value };
      });
  const selectedValue: string =
    variable.selectedValue ?? variable.defaultValue ?? "";
  /*
   * With no option for its value the browser would show "All", while
   * VariableInterpolation still filters every widget by that value. A project
   * label can be deleted or disallowed. A telemetry attribute only lists the
   * first 100 values of the last day by name, and its default is free text,
   * so its value can be missing from the list and still match data. Skipped
   * while those values load: the picker reads "Loading…" until they arrive.
   */
  const isUnavailableSelection: boolean = Boolean(
    (isProjectLabel || (isTelemetryAttribute && !props.isLoadingOptions)) &&
      selectedValue &&
      !options.some((option: DashboardVariableOption) => {
        return option.value === selectedValue;
      }),
  );

  /*
   * The single picker's choices: a value the list no longer holds first,
   * named for what it is, then the list. Names are drawn as written.
   */
  const selectOptions: Array<DropdownOption> = [
    ...(isUnavailableSelection
      ? [
          isProjectLabel
            ? getTranslatedDropdownOption(
                selectedValue,
                translator.translateText("Unavailable label") ||
                  "Unavailable label",
              )
            : getNamedDropdownOption(selectedValue, selectedValue),
        ]
      : []),
    ...options.map((option: DashboardVariableOption): DropdownOption => {
      return getNamedDropdownOption(option.value, option.label);
    }),
  ];

  const useSelect: boolean =
    isTelemetryAttribute || isCustomList || isProjectLabel;
  const label: string = variable.label || variable.name;

  /*
   * A variable that picks among one kind of resource reads its "All" as
   * all of them - "All hosts" - since that is what its widgets then show
   * (DashboardResourceScope, issue #11258).
   */
  const allLabel: string = getDashboardResourceScopeAllLabel(
    translator,
    isTelemetryAttribute && isDashboardResourceScope(variable.resourceScope)
      ? variable.resourceScope
      : undefined,
  );

  return (
    <div className="flex items-center gap-1.5">
      <label className="text-xs font-medium text-gray-500 uppercase tracking-wide">
        {label}
      </label>
      {useSelect && variable.isMultiSelect ? (
        /*
         * `selectedValues` only — never defaultValue. The popover renders
         * "All" for an empty list, and DashboardVariableInterpolation
         * resolves an empty list to no predicate, so the two agree. Seeding
         * this from defaultValue would put a filter behind a control that
         * reads "All".
         */
        <MultiSelectPopover
          options={options}
          selected={variable.selectedValues || []}
          label={label}
          isLoading={Boolean(props.isLoadingOptions)}
          isSearching={Boolean(props.isSearchingOptions)}
          allLabel={allLabel}
          maxSelections={isProjectLabel ? 100 : undefined}
          unavailableLabel={isProjectLabel ? "Unavailable label" : undefined}
          onSearchTextChange={props.onSearchTextChange}
          onChange={(next: Array<string>) => {
            props.onVariableValueChange(variable.id, { selectedValues: next });
          }}
        />
      ) : useSelect ? (
        <Dropdown
          className="relative w-40 max-w-full overflow-visible"
          isCompact={true}
          ariaLabel={label}
          // The variable's name, as the person who made it wrote it.
          isAriaLabelTranslated={true}
          /*
           * "All" is the placeholder: picking it stores selectedValue as "",
           * which no option holds, and clearing the picker picks it.
           * `??`, not `||`: that "" is a real selection and must not
           * collapse back to defaultValue. Only an unset (undefined)
           * selection falls through to the default — the same rule the
           * query side applies in Common/Utils/Dashboard/VariableInterpolation.ts,
           * so what the toolbar shows and what the widgets are filtered by
           * stay in step.
           */
          placeholder={
            props.isLoadingOptions
              ? translator.translateText("Loading…")
              : allLabel
          }
          isPlaceholderTranslated={true}
          options={selectOptions}
          value={findDropdownOption(selectOptions, selectedValue)}
          disabled={props.isLoadingOptions}
          isLoading={props.isSearchingOptions}
          onSearchTextChange={props.onSearchTextChange}
          onChange={(next: DropdownValue | Array<DropdownValue> | null) => {
            props.onVariableValueChange(variable.id, {
              selectedValue: readPickedDropdownValue(next) ?? "",
            });
          }}
        />
      ) : (
        <input
          data-unsaved-changes-ignore
          type="text"
          aria-label={label}
          className="text-xs border border-gray-200 rounded-md px-2.5 py-1.5 bg-white text-gray-700 w-28 focus:outline-none focus:ring-2 focus:ring-blue-100 focus:border-blue-300 transition-colors"
          // `??` so clearing the box stays cleared. See the picker above.
          value={variable.selectedValue ?? variable.defaultValue ?? ""}
          placeholder={variable.name}
          onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
            props.onVariableValueChange(variable.id, {
              selectedValue: e.target.value,
            });
          }}
        />
      )}
    </div>
  );
};

export default DashboardVariableControl;
