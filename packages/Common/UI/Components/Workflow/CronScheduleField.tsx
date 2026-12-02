import FieldError from "../Forms/Fields/FieldError";
import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import Icon from "../Icon/Icon";
import InsertValueButton from "./ValuePicker/InsertValueButton";
import ReferenceChip from "./ValuePicker/ReferenceChip";
import {
  ValuePickerContextValue,
  useValuePicker,
} from "./ValuePicker/ValuePickerContext";
import {
  ValueSuggestionGroup,
  ValueSuggestionGroupKind,
} from "./ValuePicker/ValueSuggestion";
import { WorkflowViewOnlyContext } from "./WorkflowViewOnly";
import IconProp from "../../../Types/Icon/IconProp";
import CronTab from "../../../Utils/CronTab";
import { getNextRunbookRuns } from "../../../Types/Runbook/RunbookSchedule";
import { describeCronSchedule } from "../../../Utils/CronScheduleText";
import OneUptimeDate from "../../../Types/Date";
import {
  ReaderDateTimeFormat,
  getDateLocale,
  getDateTimeFormat,
  getHourOption,
  isEnglishDateLanguage,
  writeStandAloneDayName,
} from "../../../Types/DateLanguage";
import React, {
  FunctionComponent,
  ReactElement,
  useContext,
  useMemo,
  useState,
} from "react";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import TranslatedSentence from "../TranslatedSentence/TranslatedSentence";
import InlineSeparator from "../InlineSeparator/InlineSeparator";

export interface ComponentProps {
  initialValue?: string | null | undefined;
  onChange: (value: string) => void;
  error?: string | undefined;
  placeholder?: string | undefined;
  tabIndex?: number | undefined;
  /*
   * The timezone the schedule is read in (a Cron Job monitor's). The
   * sentence names it and the next runs are found and written on its wall
   * clock. Unset, the schedule is UTC, as a workflow's is.
   */
  timezone?: string | undefined;
  // False where no variable can stand for the schedule (outside a workflow).
  allowVariables?: boolean | undefined;
}

type ScheduleMode = "preset" | "custom" | "variable";

const PRESET_OPTIONS: Array<DropdownOption> = CronTab.PRESETS.map(
  (preset: { label: string; value: string }) => {
    return {
      label: preset.label,
      value: preset.value,
    };
  },
);

const PRESET_VALUES: Set<string> = new Set(
  CronTab.PRESETS.map((preset: { value: string }) => {
    return preset.value;
  }),
);

/*
 * A schedule is set up before the workflow runs, so only a variable can
 * stand for one - never a step's return value.
 */
const isVariableGroup: (group: ValueSuggestionGroup) => boolean = (
  group: ValueSuggestionGroup,
): boolean => {
  return (
    group.kind === ValueSuggestionGroupKind.WorkflowVariables ||
    group.kind === ValueSuggestionGroupKind.GlobalVariables
  );
};

const NEXT_RUNS: string = translationKey("Next runs");

const NO_VARIABLES_MESSAGE: string = translationKey(
  "There are no variables yet. Add one under this workflow's Variables, or a global one for every workflow in the project.",
);

const normalizeInitialValue: (value: string | null | undefined) => string = (
  value: string | null | undefined,
): string => {
  if (value === null || value === undefined) {
    return "";
  }
  return `${value}`;
};

const inferInitialMode: (value: string) => ScheduleMode = (
  value: string,
): ScheduleMode => {
  const trimmed: string = value.trim();

  if (CronTab.isVariableExpression(trimmed)) {
    return "variable";
  }

  if (trimmed !== "" && !PRESET_VALUES.has(trimmed)) {
    return "custom";
  }

  return "preset";
};

/*
 * A next run's shape, on `use12HourFormat`'s clock: "09:00", or "9:00 AM"
 * with no zero (getHourOption).
 */
const getNextRunFormat: (
  use12HourFormat: boolean,
) => Intl.DateTimeFormatOptions = (
  use12HourFormat: boolean,
): Intl.DateTimeFormatOptions => {
  return {
    weekday: "short",
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: getHourOption(use12HourFormat),
    minute: "2-digit",
    hour12: use12HourFormat,
  };
};

/*
 * A next run, in UTC as the schedule is: "Mon, Oct 26, 2026, 09:00 UTC",
 * or in the language of the list it is under - "Mo., 26. Okt. 2026, 09:00
 * UTC" - on the Gregorian calendar and in the language's own digits, as
 * every date is (Common/Types/DateLanguage). On a 24-hour clock unless the
 * reader chose a 12-hour one in User Settings: "Mon, Oct 26, 2026, 9:00 AM
 * UTC" (#10304). A schedule read in another timezone has its runs written
 * on that wall clock, named after it: "Tue, Sep 22, 2026, 02:00
 * Europe/Oslo".
 */
export const formatNextRun: (
  date: Date,
  language: string,
  timezone?: string | undefined,
) => string = (
  date: Date,
  language: string,
  timezone?: string | undefined,
): string => {
  const zone: string = timezone || "UTC";
  const options: Intl.DateTimeFormatOptions = getNextRunFormat(
    OneUptimeDate.getChosen12HourFormatOr(false),
  );

  const english: () => string = (): string => {
    const englishFormat: ReaderDateTimeFormat | null = getDateTimeFormat({
      locale: "en-US",
      timezones: [zone],
      options: options,
    });

    return englishFormat
      ? `${englishFormat.format(date)} ${zone}`
      : date.toUTCString();
  };

  if (isEnglishDateLanguage(language)) {
    return english();
  }

  const format: ReaderDateTimeFormat | null = getDateTimeFormat({
    locale: getDateLocale(language),
    timezones: [zone],
    options: options,
  });

  if (!format) {
    return english();
  }

  // An item of the list, which starts with its day's name (#7660).
  return `${writeStandAloneDayName({
    name: format.format(date),
    language: language,
    context: "menu",
  })} ${zone}`;
};

/**
 * A rich picker for the workflow "Schedule" trigger. It lets the user choose a
 * common schedule from a preset list, write any custom cron expression (with a
 * live human-readable description, next-run preview and validation), or point
 * the schedule at a workflow / global variable that resolves to a cron
 * expression when the workflow is saved.
 */
const CronScheduleField: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const initialValue: string = useMemo(() => {
    return normalizeInitialValue(props.initialValue);
  }, []);

  const [value, setValue] = useState<string>(initialValue);
  const [mode, setMode] = useState<ScheduleMode>(
    inferInitialMode(initialValue),
  );
  const picker: ValuePickerContextValue = useValuePicker();
  /*
   * A step opened to be read (WorkflowViewOnly): the schedule as it is - the
   * kind of schedule picked, then the schedule and its next runs - with
   * nothing to clear or change it by. ArgumentsForm holds the controls
   * still in WorkflowViewOnlyFieldset.
   */
  const isViewOnly: boolean = useContext(WorkflowViewOnlyContext);

  const emit: (next: string) => void = (next: string): void => {
    setValue(next);
    props.onChange(next);
  };

  const trimmedValue: string = value.trim();
  const isVariable: boolean = CronTab.isVariableExpression(trimmedValue);

  const validationError: string | null = useMemo(() => {
    if (trimmedValue === "" || isVariable) {
      return null;
    }
    return CronTab.getValidationError(trimmedValue);
  }, [trimmedValue, isVariable]);

  const description: string | null = useMemo(() => {
    if (trimmedValue === "" || isVariable || validationError) {
      return null;
    }
    return describeCronSchedule(trimmedValue, translator, props.timezone);
  }, [trimmedValue, isVariable, validationError, translator, props.timezone]);

  const nextRuns: Array<Date> = useMemo(() => {
    if (trimmedValue === "" || isVariable || validationError) {
      return [];
    }
    try {
      // On the timezone's wall clock, as the server finds them (DST and all).
      return props.timezone
        ? getNextRunbookRuns({
            cron: trimmedValue,
            timezone: props.timezone,
            after: new Date(),
            count: 3,
          })
        : CronTab.getNextExecutionTimes(trimmedValue, 3, new Date());
    } catch {
      return [];
    }
  }, [trimmedValue, isVariable, validationError, props.timezone]);

  const selectedPresetOption: DropdownOption | undefined = PRESET_OPTIONS.find(
    (option: DropdownOption) => {
      return option.value === trimmedValue;
    },
  );

  const renderModeTab: (args: {
    tabMode: ScheduleMode;
    label: string;
    icon: IconProp;
  }) => ReactElement = (args: {
    tabMode: ScheduleMode;
    label: string;
    icon: IconProp;
  }): ReactElement => {
    const isActive: boolean = mode === args.tabMode;
    return (
      <button
        type="button"
        // Which kind of schedule is picked, said as well as shown.
        aria-pressed={isActive}
        onClick={() => {
          setMode(args.tabMode);
        }}
        className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
          isActive
            ? "bg-white text-indigo-700 shadow-sm ring-1 ring-gray-200"
            : "text-gray-500 hover:text-gray-700"
        }`}
      >
        <Icon
          icon={args.icon}
          className={`h-3.5 w-3.5 ${
            isActive ? "text-indigo-600" : "text-gray-400"
          }`}
        />
        {translator.translateText(args.label)}
      </button>
    );
  };

  const renderPreview: () => ReactElement | null = (): ReactElement | null => {
    if (isVariable) {
      return null;
    }

    if (validationError) {
      return (
        <div className="flex items-start gap-2 rounded-md border border-red-200 bg-red-50/60 px-3 py-2 text-xs text-red-800">
          <Icon
            icon={IconProp.Error}
            className="h-4 w-4 text-red-500 mt-0.5 flex-shrink-0"
          />
          <div>
            <p className="font-semibold">
              {translator.translateText("Not a valid cron expression")}
            </p>
            <p className="text-red-700">{validationError}</p>
          </div>
        </div>
      );
    }

    if (!description) {
      return null;
    }

    // The runs are dated in the language their heading is in.
    const nextRunsLanguage: string = translator.hasTranslation(NEXT_RUNS)
      ? translator.language
      : "en";

    return (
      <div className="rounded-md border border-gray-200 bg-gray-50/60 px-3 py-2.5">
        <div className="flex items-start gap-2">
          <Icon
            icon={IconProp.Clock}
            className="h-4 w-4 text-indigo-500 mt-0.5 flex-shrink-0"
          />
          <div className="min-w-0">
            <p className="text-sm font-medium text-gray-800">{description}</p>
            {nextRuns.length > 0 && (
              <div className="mt-1.5">
                <p className="text-xs font-semibold uppercase tracking-wider text-gray-500">
                  {translator.translateText(NEXT_RUNS)}
                </p>
                <ul className="mt-0.5 space-y-0.5">
                  {nextRuns.map((run: Date, index: number) => {
                    return (
                      <li
                        key={index}
                        className="text-xs text-gray-600 font-mono"
                      >
                        {formatNextRun(run, nextRunsLanguage, props.timezone)}
                      </li>
                    );
                  })}
                </ul>
              </div>
            )}
          </div>
        </div>
      </div>
    );
  };

  return (
    <div className="space-y-3">
      {/* Mode selector */}
      <div className="inline-flex items-center gap-1 rounded-lg bg-gray-100 p-1">
        {renderModeTab({
          tabMode: "preset",
          label: "Common schedules",
          icon: IconProp.Clock,
        })}
        {renderModeTab({
          tabMode: "custom",
          label: "Custom cron",
          icon: IconProp.Code,
        })}
        {props.allowVariables === false
          ? null
          : renderModeTab({
              tabMode: "variable",
              label: "Variable",
              icon: IconProp.Variable,
            })}
      </div>

      {mode === "preset" && (
        <div className="space-y-3">
          <Dropdown
            options={PRESET_OPTIONS}
            value={selectedPresetOption}
            placeholder="Select a schedule"
            // Nothing to clear on a view.
            disabled={isViewOnly}
            tabIndex={props.tabIndex}
            onChange={(
              newValue: DropdownValue | Array<DropdownValue> | null,
            ) => {
              if (typeof newValue === "string") {
                emit(newValue);
              }
            }}
          />
          {!selectedPresetOption && trimmedValue !== "" && !isVariable && (
            <p className="text-xs text-gray-500">
              <TranslatedSentence
                template="Your current schedule {{schedule}} is not one of the presets. Switch to {{customCron}} to edit it."
                slots={{
                  schedule: (
                    <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-700">
                      {trimmedValue}
                    </code>
                  ),
                  customCron: (
                    <button
                      type="button"
                      className="text-indigo-600 underline hover:text-indigo-700"
                      onClick={() => {
                        setMode("custom");
                      }}
                    >
                      {translator.translateText("Custom cron")}
                    </button>
                  ),
                }}
              />
            </p>
          )}
          {renderPreview()}
        </div>
      )}

      {mode === "custom" && (
        <div className="space-y-3">
          <input
            type="text"
            value={value}
            spellCheck={false}
            autoComplete="off"
            tabIndex={props.tabIndex}
            placeholder={
              translator.translateText(props.placeholder) ||
              translator.translateTemplate("e.g. {{example}}", {
                example: "0 */18 * * *",
              })
            }
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              emit(event.target.value);
            }}
            className={`block w-full rounded-md border bg-white px-3 py-2 font-mono text-sm placeholder-gray-400 focus:outline-none focus:ring-1 ${
              validationError
                ? "border-red-300 focus:border-red-500 focus:ring-red-500"
                : "border-gray-300 focus:border-indigo-500 focus:ring-indigo-500"
            }`}
          />
          <p className="text-xs text-gray-500 font-mono">
            {translator.translateText(
              "minute hour day-of-month month day-of-week",
            )}
          </p>
          {renderPreview()}
        </div>
      )}

      {mode === "variable" && (
        <div className="space-y-3">
          {isVariable ? (
            <div className="flex items-center justify-between gap-3 rounded-md border border-gray-200 bg-white px-3 py-2">
              <div className="flex min-w-0 items-center gap-2">
                <ReferenceChip
                  reference={trimmedValue}
                  description={picker.describeReference(trimmedValue)}
                />
              </div>
              {/* Not on a view, where the variable is only read. */}
              {isViewOnly ? null : (
                <div className="flex items-center gap-2 flex-shrink-0">
                  <InsertValueButton
                    className="text-xs font-medium text-indigo-600 hover:text-indigo-700"
                    ariaLabel="Change the variable"
                    groupFilter={isVariableGroup}
                    searchPlaceholder="Search variables"
                    emptyMessage={NO_VARIABLES_MESSAGE}
                    dataTestId="cron-schedule-change-variable"
                    onPick={(reference: string) => {
                      setMode("variable");
                      emit(reference);
                    }}
                  >
                    {translator.translateText("Change")}
                  </InsertValueButton>
                  <span className="text-gray-300">
                    <InlineSeparator markOnly />
                  </span>
                  <button
                    type="button"
                    className="text-xs font-medium text-gray-500 hover:text-gray-700"
                    onClick={() => {
                      emit("");
                      setMode("preset");
                    }}
                  >
                    {translator.translateText("Clear")}
                  </button>
                </div>
              )}
            </div>
          ) : (
            <InsertValueButton
              className="inline-flex items-center gap-1.5 rounded-md border border-gray-300 bg-white px-3 py-2 text-sm font-medium text-gray-700 hover:bg-gray-50 hover:border-gray-400"
              ariaLabel="Select a variable"
              groupFilter={isVariableGroup}
              searchPlaceholder="Search variables"
              emptyMessage={NO_VARIABLES_MESSAGE}
              dataTestId="cron-schedule-select-variable"
              onPick={(reference: string) => {
                setMode("variable");
                emit(reference);
              }}
            >
              <Icon
                icon={IconProp.Variable}
                className="h-4 w-4 text-gray-500"
              />
              {translator.translateText("Select a variable")}
            </InsertValueButton>
          )}

          <div className="flex items-start gap-2 rounded-md border border-gray-200 bg-gray-50/60 px-3 py-2 text-xs text-gray-600">
            <Icon
              icon={IconProp.Info}
              className="h-4 w-4 text-gray-400 mt-0.5 flex-shrink-0"
            />
            <p>
              <TranslatedSentence
                template="The variable is resolved when the workflow is saved. It must contain a valid cron expression (for example {{example}}). Component return values can't be used here because the schedule is set up before the workflow runs."
                slots={{
                  example: (
                    <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-700">
                      0 */18 * * *
                    </code>
                  ),
                }}
              />
            </p>
          </div>
        </div>
      )}

      {props.error && (
        <FieldError message={props.error} className="text-xs" announce="none" />
      )}
    </div>
  );
};

export default CronScheduleField;
