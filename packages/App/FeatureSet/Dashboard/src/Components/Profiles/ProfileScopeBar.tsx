import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import Dropdown, {
  DropdownOption,
  DropdownOptionGroup,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Icon from "Common/UI/Components/Icon/Icon";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import IconProp from "Common/Types/Icon/IconProp";
import OneUptimeDate from "Common/Types/Date";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import {
  getGlobalTranslator,
  translatableTerm,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatCompactDuration } from "../../Utils/Milliseconds";
import {
  PROFILE_KIND_DESCRIPTIONS,
  PROFILE_KIND_LABELS,
  ProfileKindChoice,
  ProfileKindChoices,
} from "../../Utils/ProfilesView";
import { ProfilesCompareMode } from "../../Utils/ProfilesUrlState";
import {
  COMPARE_CHANGES_HEADING,
  COMPARE_LABELS,
  COMPARE_OFF,
  MORE_PROFILE_TYPES,
  RAW_TYPE_LABEL,
} from "./ProfileCopy";

/*
 * WHAT THE PROFILER IS LOOKING AT, IN ONE BAR (#11684).
 *
 *   [ Service ▾ ]  [ CPU time | Memory | … | More profile types ▾ ]
 *   ────────────────────────────────────────────────────────────────────────
 *   [ Search functions or files… ]  [ Time range picker ▾ ] [↻]  Compare [▾]
 *   [ View Traces | View Logs ]     [ Create monitor | Add to dashboard | Declare incident ]
 *
 * Uses the shared TelemetryTimeRangePicker (custom ranges + all presets) and
 * a function/file filter input matching Logs, Metrics, Traces, and Exceptions.
 */

export interface ProfileScopeService {
  id: string;
  name: string;
  // "Host", "Kubernetes cluster" - shown beside a resource that is no service.
  typeLabel?: string | undefined;
  sampleCount: number;
}

export interface ProfileDeployOption {
  time: Date;
  // What the deploy shipped: a version, or the change's title.
  label: string;
  // When, as the reader says it ("3 hours ago").
  whenText: string;
}

export interface ComponentProps {
  // Null when the page is about one resource (a service's own page).
  services: Array<ProfileScopeService> | null;
  selectedServiceId: string | null;
  onSelectService: (serviceId: string | null) => void;

  choices: ProfileKindChoices;
  selectedKind: ProfileKindChoice;
  onSelectKind: (selection: string) => void;

  rangeMinutes: number;
  customWindow: { startTime: Date; endTime: Date } | null;
  onSelectRange: (minutes: number) => void;
  onTimeRangeChange?: ((value: RangeStartAndEndDateTime) => void) | undefined;

  searchQuery?: string | undefined;
  onSearchQueryChange?: ((value: string) => void) | undefined;

  compareMode: ProfilesCompareMode | null;
  changeTime: Date | null;
  deploys: Array<ProfileDeployOption>;
  onCompare: (mode: ProfilesCompareMode | null, changeTime?: Date) => void;

  onRefresh: () => void;
  actions?: ReactNode | undefined;
}

const ALL_SERVICES_VALUE: string = "__all__";
const DEPLOY_VALUE_PREFIX: string = "deploy:";

/*
 * Maps the Profiler's stored rangeMinutes / customWindow to the shared
 * TelemetryTimeRangePicker value, and maps picker presets back to minutes
 * when one of the standard preset durations is picked.
 */
const MINUTES_TO_TIME_RANGE: Readonly<Record<number, TimeRange>> = {
  15: TimeRange.PAST_FIFTEEN_MINS,
  60: TimeRange.PAST_ONE_HOUR,
  1440: TimeRange.PAST_ONE_DAY,
  10080: TimeRange.PAST_ONE_WEEK,
};

export const TIME_RANGE_TO_MINUTES: Readonly<
  Partial<Record<TimeRange, number>>
> = {
  [TimeRange.PAST_FIFTEEN_MINS]: 15,
  [TimeRange.PAST_ONE_HOUR]: 60,
  [TimeRange.PAST_ONE_DAY]: 1440,
  [TimeRange.PAST_ONE_WEEK]: 10080,
};

export function toProfileTimeRangeValue(data: {
  rangeMinutes: number;
  customWindow: { startTime: Date; endTime: Date } | null;
}): RangeStartAndEndDateTime {
  if (data.customWindow) {
    return {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(
        data.customWindow.startTime,
        data.customWindow.endTime,
      ),
    };
  }

  return {
    range: MINUTES_TO_TIME_RANGE[data.rangeMinutes] || TimeRange.PAST_ONE_HOUR,
  };
}

/*
 * A range's button: "15m", "1h", "7d" in English, the reader's short unit
 * and digits in their language ("15 Min.", "۷ روز"; #8455).
 */
export function getRangeLabel(
  minutes: number,
  translator: Translator = getGlobalTranslator(),
): string {
  if (minutes < 60) {
    return formatCompactDuration(translator, { minutes });
  }

  if (minutes < 24 * 60) {
    return formatCompactDuration(translator, {
      hours: Math.round(minutes / 60),
    });
  }

  return formatCompactDuration(translator, {
    days: Math.round(minutes / (24 * 60)),
  });
}

const ProfileScopeBar: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // Group headings are drawn as given: looked up here.
  const heading: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const serviceOptions: Array<DropdownOption> = [
    // English: the Dropdown looks it up.
    { value: ALL_SERVICES_VALUE, label: "All services" },
    ...(props.services || []).map(
      (service: ProfileScopeService): DropdownOption => {
        return {
          value: service.id,
          label: service.typeLabel
            ? `${service.name} · ${heading(service.typeLabel)}`
            : service.name,
          isUserContent: true,
        };
      },
    ),
  ];

  const selectedServiceOption: DropdownOption | undefined = serviceOptions.find(
    (option: DropdownOption): boolean => {
      return option.value === (props.selectedServiceId || ALL_SERVICES_VALUE);
    },
  );

  const compareGroups: Array<DropdownOption | DropdownOptionGroup> = [
    { value: "", label: COMPARE_OFF },
    {
      label: heading(translationKey("Earlier")),
      options: [
        ProfilesCompareMode.Previous,
        ProfilesCompareMode.Day,
        ProfilesCompareMode.Week,
      ].map((mode: ProfilesCompareMode): DropdownOption => {
        return { value: mode, label: COMPARE_LABELS[mode] };
      }),
    },
  ];

  if (props.deploys.length > 0) {
    compareGroups.push({
      label: heading(COMPARE_CHANGES_HEADING),
      options: props.deploys.map(
        (deploy: ProfileDeployOption): DropdownOption => {
          return {
            value: `${DEPLOY_VALUE_PREFIX}${deploy.time.toISOString()}`,
            label: translator.translateTemplate("{{deploy}} · {{when}}", {
              deploy: deploy.label,
              when: deploy.whenText,
            }),
            isUserContent: true,
          };
        },
      ),
    });
  }

  const compareValue: string =
    props.compareMode === ProfilesCompareMode.Change && props.changeTime
      ? `${DEPLOY_VALUE_PREFIX}${props.changeTime.toISOString()}`
      : props.compareMode || "";

  const flatCompareOptions: Array<DropdownOption> = compareGroups.flatMap(
    (item: DropdownOption | DropdownOptionGroup): Array<DropdownOption> => {
      return "options" in item ? item.options : [item];
    },
  );

  let selectedCompareOption: DropdownOption | undefined =
    flatCompareOptions.find((option: DropdownOption): boolean => {
      return option.value === compareValue;
    });

  // A deploy that is no longer listed (older than a week) is still named.
  if (!selectedCompareOption && props.changeTime) {
    selectedCompareOption = {
      value: compareValue,
      label: translator.translateTemplate("The change at {{time}}", {
        time: OneUptimeDate.getDateAsLocalFormattedString(props.changeTime),
      }),
      isUserContent: true,
    };
  }

  const segmentClass: (isActive: boolean) => string = (
    isActive: boolean,
  ): string => {
    return `whitespace-nowrap rounded-md px-3 py-1.5 text-sm font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
      isActive
        ? "bg-white text-gray-900 shadow-sm ring-1 ring-gray-200"
        : "text-gray-600 hover:text-gray-900"
    }`;
  };

  /*
   * A raw type by its own name, and the kind it is of: "samples (CPU
   * time)" is the eBPF profiler's CPU samples, counted rather than timed,
   * and a type of no known kind reads "custom (Other)". Composed here, so
   * the menu never looks a raw name up as a word to translate.
   */
  const rawTypeOptions: Array<{ value: string; label: string }> =
    props.choices.rawTypes.map(
      (choice: ProfileKindChoice): { value: string; label: string } => {
        return {
          value: choice.selection,
          label: translator.translateTemplate(RAW_TYPE_LABEL, {
            type: choice.selection,
            kind: translatableTerm(PROFILE_KIND_LABELS[choice.category]),
          }),
        };
      },
    );

  const activeRawType: { value: string; label: string } | undefined = props
    .selectedKind.isRawType
    ? rawTypeOptions.find((option: { value: string; label: string }) => {
        return option.value === props.selectedKind.selection;
      })
    : undefined;

  const hasKindRow: boolean =
    props.choices.kinds.length > 0 || rawTypeOptions.length > 0;
  const hasFirstRow: boolean = Boolean(props.services) || hasKindRow;

  const timeRangeValue: RangeStartAndEndDateTime = toProfileTimeRangeValue({
    rangeMinutes: props.rangeMinutes,
    customWindow: props.customWindow,
  });

  const handleTimeRangeChange: (value: RangeStartAndEndDateTime) => void = (
    value: RangeStartAndEndDateTime,
  ): void => {
    if (props.onTimeRangeChange) {
      props.onTimeRangeChange(value);
      return;
    }

    const mappedMinutes: number | undefined =
      TIME_RANGE_TO_MINUTES[value.range];
    if (mappedMinutes !== undefined) {
      props.onSelectRange(mappedMinutes);
    }
  };

  return (
    <div
      className="mb-4 rounded-xl border border-gray-200 bg-white p-3 shadow-sm sm:p-4"
      data-testid="profiles-scope-bar"
    >
      {hasFirstRow ? (
        <div
          className="flex flex-wrap items-center gap-3"
          data-testid="profiles-scope-what"
        >
          {props.services ? (
            <div
              className="w-full sm:w-60"
              data-testid="profiles-service-picker"
            >
              <Dropdown
                options={serviceOptions}
                value={selectedServiceOption}
                ariaLabel="Service"
                isClearable={false}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  const id: string = value ? value.toString() : "";
                  props.onSelectService(
                    !id || id === ALL_SERVICES_VALUE ? null : id,
                  );
                }}
              />
            </div>
          ) : (
            <></>
          )}

          {hasKindRow ? (
            <div
              className="flex max-w-full flex-wrap items-center gap-1 rounded-lg border border-gray-200 bg-gray-50 p-1"
              role="group"
              aria-label={translator.translateText("What to analyze")}
              data-testid="profiles-kind-picker"
            >
              {props.choices.kinds.map((choice: ProfileKindChoice) => {
                const isActive: boolean =
                  !props.selectedKind.isRawType &&
                  props.selectedKind.selection === choice.selection;

                return (
                  <button
                    key={choice.selection}
                    type="button"
                    aria-pressed={isActive}
                    title={translator.translateText(
                      PROFILE_KIND_DESCRIPTIONS[choice.category],
                    )}
                    className={segmentClass(isActive)}
                    data-testid={`profiles-kind-${choice.selection}`}
                    onClick={() => {
                      props.onSelectKind(choice.selection);
                    }}
                  >
                    {translator.translateText(
                      PROFILE_KIND_LABELS[choice.category],
                    )}
                  </button>
                );
              })}
              {rawTypeOptions.length > 0 ? (
                <MoreMenu
                  ariaLabel={MORE_PROFILE_TYPES}
                  isMenuPortaled={true}
                  elementToBeShownInsteadOfButton={
                    <button
                      type="button"
                      className={`${segmentClass(Boolean(activeRawType))} inline-flex max-w-full items-center gap-1`}
                      data-testid="profiles-raw-type-picker"
                    >
                      <span className="truncate">
                        {activeRawType
                          ? activeRawType.label
                          : translator.translateText(MORE_PROFILE_TYPES)}
                      </span>
                      <Icon
                        icon={IconProp.ChevronDown}
                        className="h-3.5 w-3.5 flex-none text-gray-400"
                      />
                    </button>
                  }
                >
                  {rawTypeOptions.map(
                    (option: { value: string; label: string }) => {
                      const isPicked: boolean =
                        activeRawType?.value === option.value;

                      return (
                        <MoreMenuItem
                          key={option.value}
                          text={option.label}
                          icon={isPicked ? IconProp.Check : undefined}
                          isIconSpaceReserved={true}
                          isChecked={isPicked}
                          dataTestId={`profiles-raw-type-${option.value}`}
                          onClick={() => {
                            props.onSelectKind(option.value);
                          }}
                        />
                      );
                    },
                  )}
                </MoreMenu>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}

      <div
        className={`flex flex-wrap items-center gap-x-3 gap-y-2 ${
          hasFirstRow ? "mt-3 border-t border-gray-100 pt-3" : ""
        }`}
        data-testid="profiles-scope-when"
      >
        {props.onSearchQueryChange ? (
          <div className="relative min-w-0 flex-[1_1_14rem]">
            <Icon
              icon={IconProp.Search}
              className="pointer-events-none absolute start-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-gray-400"
            />
            <input
              type="text"
              value={props.searchQuery || ""}
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                props.onSearchQueryChange!(event.target.value);
              }}
              placeholder={
                translator.translateText("Filter functions or files...") ||
                "Filter functions or files..."
              }
              aria-label={
                translator.translateText("Filter functions or files") ||
                "Filter functions or files"
              }
              data-testid="profiles-search-input"
              className="w-full rounded-md border border-gray-300 bg-white py-1.5 pe-7 ps-8 text-xs text-gray-900 placeholder:text-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500"
            />
            {props.searchQuery && props.searchQuery.length > 0 ? (
              <button
                type="button"
                aria-label={
                  translator.translateText("Clear function filter") ||
                  "Clear function filter"
                }
                data-testid="profiles-search-clear"
                onClick={() => {
                  props.onSearchQueryChange!("");
                }}
                className="absolute end-1.5 top-1/2 -translate-y-1/2 rounded p-0.5 text-gray-400 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              >
                <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
              </button>
            ) : null}
          </div>
        ) : null}

        <div
          className="flex max-w-full flex-wrap items-center gap-2"
          data-testid="profiles-range-picker"
        >
          <TelemetryTimeRangePicker
            value={timeRangeValue}
            onChange={handleTimeRangeChange}
          />
          <button
            type="button"
            onClick={props.onRefresh}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 text-xs font-medium text-gray-700 shadow-sm hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            title={translator.translateText("Refresh")}
            aria-label={translator.translateText("Refresh")}
            data-testid="profiles-refresh"
          >
            <Icon icon={IconProp.Refresh} className="h-3.5 w-3.5" />
            <span>{translator.translateText("Refresh")}</span>
          </button>
        </div>

        <div className="flex w-full min-w-0 items-center gap-2 sm:w-auto">
          <span className="flex-none text-xs font-medium text-gray-600">
            {translator.translateText("Compare with")}
          </span>
          <div
            className="min-w-0 flex-1 sm:w-64 sm:flex-none"
            data-testid="profiles-compare-picker"
          >
            <Dropdown
              options={compareGroups}
              value={selectedCompareOption}
              ariaLabel="Compare with"
              isClearable={false}
              isCompact={true}
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                const picked: string = value ? value.toString() : "";

                if (!picked) {
                  props.onCompare(null);
                  return;
                }

                if (picked.startsWith(DEPLOY_VALUE_PREFIX)) {
                  props.onCompare(
                    ProfilesCompareMode.Change,
                    new Date(picked.substring(DEPLOY_VALUE_PREFIX.length)),
                  );
                  return;
                }

                props.onCompare(picked as ProfilesCompareMode);
              }}
            />
          </div>
        </div>

        {props.actions ? (
          <div className="flex flex-wrap items-center gap-2 md:ms-auto">
            {props.actions}
          </div>
        ) : null}
      </div>
    </div>
  );
};

export default ProfileScopeBar;
