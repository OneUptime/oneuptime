import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import IconProp from "../../../Types/Icon/IconProp";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import { getDefaultChoiceLabel } from "../../Utils/DefaultChoiceLabel";
import {
  DropdownHorizontalAlignment,
  useDropdownHorizontalAlignment,
} from "../../Utils/DropdownAlignment";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import Icon from "../Icon/Icon";
import { TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME } from "../Table/TableHeaderControls";
import LayeredPopover from "../Tooltip/LayeredPopover";
import Tooltip from "../Tooltip/Tooltip";
import CustomTimeRangeModal from "./CustomTimeRangeModal";
import {
  TIME_RANGE_LABEL_SEPARATOR,
  TIME_RANGE_PRESET_OPTIONS,
  TimeRangePickerPresetOption,
  getTimeRangeButtonLabel,
  getTimeRangeLabel,
} from "./TimeRangeLabel";
import {
  ParsedRelativeTimeRange,
  canStepTimeRangeForward,
  parseRelativeTimeRangeShorthand,
  stepTimeRangeWindow,
} from "./TimeRangeShorthand";

/*
 * How a range is named lives in TimeRangeLabel, React-free, so a page's
 * pure helpers name a range as this button does (issue #10552). Exported
 * from here as well, as they always were.
 */
export type { TimeRangePickerPresetOption } from "./TimeRangeLabel";
export {
  TIME_RANGE_LABEL_SEPARATOR,
  TIME_RANGE_PRESET_OPTIONS,
  getTimeRangeButtonLabel,
  getTimeRangeLabel,
} from "./TimeRangeLabel";
export {
  canStepTimeRangeForward,
  parseRelativeTimeRangeShorthand,
  stepTimeRangeWindow,
} from "./TimeRangeShorthand";

/*
 * A time range anchored on what the page is about rather than on now, such
 * as "Around the start" of an incident. The page works its window out; the
 * picker lists it and says when it is the one picked.
 */
export interface TimeRangePickerMomentOption {
  id: string;
  // English. Looked up in the reader's language.
  label: string;
  // The window it covers, already written ("Nov 5, 05:14 – 06:14").
  detail?: string | undefined;
}

export interface TimeRangePickerMoments {
  // English heading above them ("Around this incident").
  heading: string;
  // English heading above the presets relative to now that follow them.
  presetsHeading: string;
  options: Array<TimeRangePickerMomentOption>;
  /*
   * The one the picker's value came from, named on the button and marked in
   * the list in place of a preset or Custom Range; null for none.
   */
  selectedId: string | null;
  onSelect: (id: string) => void;
}

/*
 * How big the picker's button is drawn.
 *
 * Compact is the small chip an explorer's toolbar and an overview page's
 * header hold, beside other chips of its size. Header is as tall as a card
 * header's buttons - 38px at every width - for a table that
 * keeps its time range in its header, beside its search and its ⋯: there a
 * chip sat a size smaller than everything around it.
 */
export enum TimeRangePickerSize {
  Compact = "compact",
  Header = "header",
}

export interface ComponentProps {
  value: RangeStartAndEndDateTime;
  onChange: (value: RangeStartAndEndDateTime) => void;
  /*
   * Prefix for the trigger and panel test ids, so each surface embedding this
   * picker keeps the selector its own tests were written against.
   */
  dataTestIdPrefix: string;
  dropdownWidthInPx: number;
  // Compact unless said otherwise.
  size?: TimeRangePickerSize | undefined;
  /*
   * Ranges anchored on what the page is about, listed first under their
   * own heading, with the presets relative to now under another. Left out,
   * the picker lists the presets alone, as it always did.
   */
  moments?: TimeRangePickerMoments | undefined;
  // The presets relative to now to list; all of them when left out.
  presetOptions?: Array<TimeRangePickerPresetOption> | undefined;
  /*
   * A dashboard's own default time range (issue #5080): when supplied, the
   * picker offers "Default (<range>)" at the top so a viewer can jump back
   * from their own pick to the dashboard's default.
   */
  defaultRange?: TimeRange | undefined;
  isOnDefaultRange?: boolean | undefined;
  onDefaultRangeSelect?: (() => void) | undefined;
  /*
   * Renders compact < / > step buttons flanking the picker to pan the active
   * time window backward or forward by one window width.
   */
  showStepButtons?: boolean | undefined;
}

// The button's box at each size; its colours follow whether it is open.
export const TIME_RANGE_PICKER_BUTTON_CLASS_NAMES: Record<
  TimeRangePickerSize,
  string
> = {
  [TimeRangePickerSize.Compact]:
    "inline-flex max-w-full items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium shadow-sm transition-colors",
  [TimeRangePickerSize.Header]: `inline-flex max-w-full items-center gap-2 rounded-md border px-3 ${TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME} text-sm font-medium shadow-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2`,
};

/*
 * At rest, the header-sized button wears the border a card's buttons and its
 * ⋯ wear (gray-300); the chip keeps its lighter one.
 */
const TIME_RANGE_PICKER_RESTING_CLASS_NAMES: Record<
  TimeRangePickerSize,
  string
> = {
  [TimeRangePickerSize.Compact]:
    "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50",
  [TimeRangePickerSize.Header]:
    "border-gray-300 bg-white text-gray-700 hover:bg-gray-50",
};

const TIME_RANGE_PICKER_ICON_CLASS_NAMES: Record<TimeRangePickerSize, string> =
  {
    [TimeRangePickerSize.Compact]: "h-3.5 w-3.5",
    [TimeRangePickerSize.Header]: "h-4 w-4 text-gray-500",
  };

const TIME_RANGE_PICKER_CHEVRON_CLASS_NAMES: Record<
  TimeRangePickerSize,
  string
> = {
  [TimeRangePickerSize.Compact]: "h-3 w-3",
  [TimeRangePickerSize.Header]: "h-4 w-4 text-gray-400",
};

const TIME_RANGE_STEP_BUTTON_BASE_CLASS_NAME: string =
  "inline-flex items-center justify-center rounded-md border border-gray-200 bg-white px-1.5 py-1.5 text-gray-500 shadow-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

export const CUSTOM_RANGE_OPTION_LABEL: string =
  translationKey("Custom Range...");

/*
 * A moment's window under its name. When it does not fit on one line, it
 * breaks between its two ends and nowhere else: "5 нояб. 2025 г., 04:44 –"
 * over "5 нояб. 2025 г., 05:44". As one run of text it broke wherever the
 * line ran out, and the dropdown left a time ("05:44"), an "AM" ("ص") or
 * part of one ("午05:44") alone on the next line in Russian, Arabic or
 * Chinese, whose dates are longer than English ones. A window that is not
 * two ends is written as it comes; the text is the same either way.
 */
export function renderTimeRangeDetail(detail: string): ReactElement {
  const ends: Array<string> = detail.split(TIME_RANGE_LABEL_SEPARATOR);

  if (ends.length !== 2) {
    return <>{detail}</>;
  }

  return (
    <>
      <span className="whitespace-nowrap">
        {`${ends[0]}${TIME_RANGE_LABEL_SEPARATOR.trimEnd()}`}
      </span>{" "}
      <span className="whitespace-nowrap">{ends[1]}</span>
    </>
  );
}

interface SelectableDropdownItem {
  key: string;
  onSelect: () => void;
}

const TimeRangePickerDropdown: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(false);
  const [quickInput, setQuickInput] = useState<string>("");
  const [highlightedIndex, setHighlightedIndex] = useState<number>(-1);
  /*
   * The custom window is edited in a modal rather than inline in this panel.
   * Two `datetime-local` fields never fitted the 288px dropdown, and the native
   * calendar those fields open renders outside this container — so the
   * click-outside handler below tore the panel down the moment a date was
   * clicked, which is what made "Custom Range..." look broken.
   */
  const [customSeedValue, setCustomSeedValue] =
    useState<InBetween<Date> | null>(null);
  // The button and what it opens: a press anywhere in it is not outside.
  const containerRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(
    null!,
  );
  const buttonRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null!);
  const dropdownRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(
    null!,
  );

  // Reset the quick-input box and keyboard highlight whenever the popover closes.
  useEffect(() => {
    if (!isOpen) {
      setQuickInput("");
      setHighlightedIndex(-1);
    }
  }, [isOpen]);

  /*
   * The edge of the button the dropdown hangs from: its start, unless that
   * leaves it no room to the line's end (a picker at the right of a table's
   * header), then its end.
   */
  const alignment: DropdownHorizontalAlignment = useDropdownHorizontalAlignment(
    {
      isOpen: isOpen,
      anchorRef: buttonRef,
      dropdownRef: dropdownRef,
      dropdownWidthInPx: props.dropdownWidthInPx,
    },
  );

  const handlePresetSelect: (range: TimeRange) => void = useCallback(
    (range: TimeRange): void => {
      props.onChange({ range });
      setIsOpen(false);
    },
    [props],
  );

  const openCustomModal: () => void = useCallback((): void => {
    /*
     * Seed the editor with the window currently on screen — the custom range
     * if one is already applied, otherwise the absolute bounds of the selected
     * preset, so the user edits what they are looking at.
     */
    setCustomSeedValue(
      props.value.range === TimeRange.CUSTOM && props.value.startAndEndDate
        ? props.value.startAndEndDate
        : RangeStartAndEndDateTimeUtil.getStartAndEndDate(props.value),
    );
    setIsOpen(false);
  }, [props.value]);

  const moments: TimeRangePickerMoments | undefined =
    props.moments && props.moments.options.length > 0
      ? props.moments
      : undefined;
  const selectedMoment: TimeRangePickerMomentOption | undefined =
    moments && moments.selectedId
      ? moments.options.find((option: TimeRangePickerMomentOption) => {
          return option.id === moments.selectedId;
        })
      : undefined;
  const presetOptions: Array<TimeRangePickerPresetOption> =
    props.presetOptions || TIME_RANGE_PRESET_OPTIONS;
  const allowedPresetRanges: Array<TimeRange> = useMemo(() => {
    return presetOptions.map((option: TimeRangePickerPresetOption) => {
      return option.range;
    });
  }, [presetOptions]);

  const hasDefaultChoice: boolean = Boolean(
    props.defaultRange && props.onDefaultRangeSelect,
  );
  const defaultChoiceLabel: string =
    hasDefaultChoice && props.defaultRange
      ? getDefaultChoiceLabel({
          translator,
          value: getTimeRangeLabel(props.defaultRange),
        })
      : "";

  const trimmedQuery: string = quickInput.trim();
  const normalizedQuery: string = trimmedQuery.toLowerCase();

  const parsedShorthand: ParsedRelativeTimeRange | null = useMemo(() => {
    if (!trimmedQuery) {
      return null;
    }

    return parseRelativeTimeRangeShorthand(trimmedQuery, {
      allowedPresets: allowedPresetRanges,
    });
  }, [trimmedQuery, allowedPresetRanges]);

  const showQuickApplyCustom: boolean = Boolean(
    parsedShorthand && !parsedShorthand.matchedPreset,
  );

  const matchesFilter: (
    englishLabel: string,
    translatedLabel?: string,
  ) => boolean = useCallback(
    (englishLabel: string, translatedLabel?: string): boolean => {
      if (!normalizedQuery) {
        return true;
      }

      if (englishLabel.toLowerCase().includes(normalizedQuery)) {
        return true;
      }

      if (
        translatedLabel &&
        translatedLabel.toLowerCase().includes(normalizedQuery)
      ) {
        return true;
      }

      return false;
    },
    [normalizedQuery],
  );

  const showDefaultOption: boolean =
    hasDefaultChoice &&
    (!normalizedQuery ||
      matchesFilter(defaultChoiceLabel) ||
      matchesFilter("default"));

  const filteredMoments: Array<TimeRangePickerMomentOption> = useMemo(() => {
    if (!moments) {
      return [];
    }

    if (!normalizedQuery) {
      return moments.options;
    }

    return moments.options.filter((option: TimeRangePickerMomentOption) => {
      return matchesFilter(
        option.label,
        translator.translateText(option.label),
      );
    });
  }, [moments, normalizedQuery, matchesFilter, translator]);

  const filteredPresets: Array<TimeRangePickerPresetOption> = useMemo(() => {
    if (!normalizedQuery) {
      return presetOptions;
    }

    return presetOptions.filter((option: TimeRangePickerPresetOption) => {
      if (parsedShorthand?.matchedPreset === option.range) {
        return true;
      }

      return matchesFilter(
        option.label,
        translator.translateText(option.label),
      );
    });
  }, [
    presetOptions,
    normalizedQuery,
    parsedShorthand,
    matchesFilter,
    translator,
  ]);

  const showCustomOption: boolean =
    !normalizedQuery ||
    matchesFilter(
      CUSTOM_RANGE_OPTION_LABEL,
      translator.translateText(CUSTOM_RANGE_OPTION_LABEL),
    ) ||
    (!showQuickApplyCustom &&
      !showDefaultOption &&
      filteredMoments.length === 0 &&
      filteredPresets.length === 0);

  const selectableItems: Array<SelectableDropdownItem> = useMemo(() => {
    const items: Array<SelectableDropdownItem> = [];

    if (showQuickApplyCustom && parsedShorthand) {
      items.push({
        key: "quick-apply",
        onSelect: () => {
          props.onChange(parsedShorthand.value);
          setIsOpen(false);
        },
      });
    }

    if (showDefaultOption && props.onDefaultRangeSelect) {
      items.push({
        key: "default",
        onSelect: () => {
          props.onDefaultRangeSelect?.();
          setIsOpen(false);
        },
      });
    }

    if (moments) {
      for (const option of filteredMoments) {
        items.push({
          key: `moment-${option.id}`,
          onSelect: () => {
            moments.onSelect(option.id);
            setIsOpen(false);
          },
        });
      }
    }

    for (const option of filteredPresets) {
      items.push({
        key: `preset-${option.range}`,
        onSelect: () => {
          handlePresetSelect(option.range);
        },
      });
    }

    if (showCustomOption) {
      items.push({
        key: "custom",
        onSelect: openCustomModal,
      });
    }

    return items;
  }, [
    showQuickApplyCustom,
    parsedShorthand,
    showDefaultOption,
    props,
    moments,
    filteredMoments,
    filteredPresets,
    showCustomOption,
    handlePresetSelect,
    openCustomModal,
  ]);

  const highlightedKey: string | null =
    highlightedIndex >= 0 && highlightedIndex < selectableItems.length
      ? selectableItems[highlightedIndex]!.key
      : null;

  const handleQuickInputKeyDown: (
    event: React.KeyboardEvent<HTMLInputElement>,
  ) => void = (event: React.KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (selectableItems.length === 0) {
        return;
      }
      setHighlightedIndex((previous: number): number => {
        return previous < 0 || previous >= selectableItems.length - 1
          ? 0
          : previous + 1;
      });
      return;
    }

    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (selectableItems.length === 0) {
        return;
      }
      setHighlightedIndex((previous: number): number => {
        return previous <= 0 ? selectableItems.length - 1 : previous - 1;
      });
      return;
    }

    if (event.key === "Enter") {
      if (selectableItems.length === 0) {
        return;
      }
      event.preventDefault();
      const targetIndex: number =
        highlightedIndex >= 0 && highlightedIndex < selectableItems.length
          ? highlightedIndex
          : 0;
      selectableItems[targetIndex]?.onSelect();
      return;
    }

    if (event.key === "Escape") {
      event.preventDefault();
      setIsOpen(false);
      buttonRef.current?.focus();
    }
  };

  /*
   * A range anchored on the page is named on the button ("Around the
   * start"), with the window it covers as the tooltip; anything else as it
   * always was.
   */
  const rangeLabel: string = getTimeRangeButtonLabel(props.value);
  const buttonLabel: string = selectedMoment
    ? selectedMoment.label
    : rangeLabel;
  const size: TimeRangePickerSize = props.size || TimeRangePickerSize.Compact;

  const isStepForwardEnabled: boolean = props.showStepButtons
    ? canStepTimeRangeForward(props.value)
    : false;

  const activeOptionClassName: string =
    "bg-indigo-50 font-medium text-indigo-700";
  const highlightedOptionClassName: string = "bg-gray-100 text-gray-900";
  const idleOptionClassName: string = "text-gray-700 hover:bg-gray-50";
  const headingClassName: string =
    "px-3 pb-1 pt-2 text-[11px] font-semibold uppercase tracking-wide text-gray-500";

  const optionStateClassName: (isActive: boolean, itemKey: string) => string = (
    isActive: boolean,
    itemKey: string,
  ): string => {
    if (isActive) {
      return activeOptionClassName;
    }
    if (highlightedKey === itemKey) {
      return highlightedOptionClassName;
    }
    return idleOptionClassName;
  };

  const quickApplyDetail: string =
    showQuickApplyCustom && parsedShorthand
      ? getTimeRangeButtonLabel(parsedShorthand.value)
      : "";

  const triggerButton: ReactElement = (
    <button
      ref={buttonRef}
      type="button"
      data-testid={`${props.dataTestIdPrefix}-button`}
      aria-haspopup="true"
      aria-expanded={isOpen}
      title={
        props.value.range === TimeRange.CUSTOM
          ? selectedMoment?.detail || translator.translateText(rangeLabel)
          : undefined
      }
      data-size={size}
      className={`${TIME_RANGE_PICKER_BUTTON_CLASS_NAMES[size]} ${
        isOpen
          ? "border-indigo-300 bg-indigo-50 text-indigo-700"
          : TIME_RANGE_PICKER_RESTING_CLASS_NAMES[size]
      }`}
      onClick={() => {
        setIsOpen(!isOpen);
      }}
    >
      <Icon
        icon={IconProp.Clock}
        className={`${TIME_RANGE_PICKER_ICON_CLASS_NAMES[size]} shrink-0`}
      />
      <span className="min-w-0 truncate">
        {translator.translateText(buttonLabel)}
      </span>
      <Icon
        icon={IconProp.ChevronDown}
        className={`${TIME_RANGE_PICKER_CHEVRON_CLASS_NAMES[size]} shrink-0 transition-transform ${isOpen ? "rotate-180" : ""}`}
      />
    </button>
  );

  /*
   * In a row too narrow for a custom range's two dates (a phone), the
   * label is cut short rather than the row running off the screen; the
   * whole custom range is the button's tooltip.
   *
   * The dropdown is drawn over the page from the button (LayeredPopover):
   * inside a list's card - a logs viewer with no filter bar - or a side
   * panel's scrolling body, the box around the button cut off its foot
   * (#9859). It opens above the button where the window has no room under
   * it, follows the button as the page scrolls, and closes on Escape or a
   * press outside it.
   */
  return (
    <div ref={containerRef} className="min-w-0 max-w-full">
      {props.showStepButtons ? (
        <div className="inline-flex max-w-full items-center gap-1">
          <Tooltip text="Previous time window">
            <button
              type="button"
              data-testid={`${props.dataTestIdPrefix}-step-backward`}
              aria-label={translator.translateText("Previous time window")}
              className={`${TIME_RANGE_STEP_BUTTON_BASE_CLASS_NAME} hover:border-gray-300 hover:bg-gray-50 hover:text-gray-700`}
              onClick={() => {
                props.onChange(stepTimeRangeWindow(props.value, "backward"));
              }}
            >
              <Icon icon={IconProp.ChevronLeft} className="h-3.5 w-3.5" />
            </button>
          </Tooltip>

          {triggerButton}

          <Tooltip text="Next time window">
            <button
              type="button"
              data-testid={`${props.dataTestIdPrefix}-step-forward`}
              aria-label={translator.translateText("Next time window")}
              disabled={!isStepForwardEnabled}
              className={`${TIME_RANGE_STEP_BUTTON_BASE_CLASS_NAME} ${getHandDrawnButtonStateClassName(
                {
                  isLocked: !isStepForwardEnabled,
                  hoverClassName:
                    "hover:border-gray-300 hover:bg-gray-50 hover:text-gray-700",
                },
              )}`}
              onClick={() => {
                if (isStepForwardEnabled) {
                  props.onChange(stepTimeRangeWindow(props.value, "forward"));
                }
              }}
            >
              <Icon icon={IconProp.ChevronRight} className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        </div>
      ) : (
        triggerButton
      )}

      {isOpen && (
        <LayeredPopover
          anchorRef={buttonRef}
          ownerRef={containerRef}
          align={
            alignment === DropdownHorizontalAlignment.Right ? "end" : "start"
          }
          onClose={() => {
            setIsOpen(false);
          }}
        >
          <div
            ref={dropdownRef}
            data-testid={`${props.dataTestIdPrefix}-dropdown`}
            data-align={alignment}
            className={`${
              (props.dropdownWidthInPx ?? 288) >= 320 ? "w-80" : "w-72"
            } max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white shadow-lg`}
          >
            {/* Quick relative input & preset filter */}
            <div className="border-b border-gray-100 p-2">
              <div className="relative">
                <span
                  className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-2.5 text-gray-400"
                  aria-hidden="true"
                >
                  <Icon icon={IconProp.Search} className="h-3.5 w-3.5" />
                </span>
                <input
                  data-unsaved-changes-ignore
                  type="text"
                  autoFocus={true}
                  value={quickInput}
                  data-testid={`${props.dataTestIdPrefix}-quick-input`}
                  aria-label={translator.translateText(
                    "Quick time range or filter presets",
                  )}
                  placeholder={translator.translateText(
                    "Type e.g. 15m, 6h, 3d or filter presets…",
                  )}
                  onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                    const nextValue: string = event.target.value;
                    setQuickInput(nextValue);
                    setHighlightedIndex(nextValue.trim().length > 0 ? 0 : -1);
                  }}
                  onKeyDown={handleQuickInputKeyDown}
                  className="block w-full rounded-md border border-gray-200 bg-white py-1.5 ps-8 pe-2.5 text-xs text-gray-700 placeholder-gray-400 focus:border-indigo-300 focus:outline-none focus:ring-1 focus:ring-indigo-300"
                />
              </div>
            </div>

            {/*
             * Preset options: two to a row when showing the standard preset
             * list (without page-anchored moments or a filter query) so every
             * preset, Default and Custom Range stay visible at once without
             * hiding longer ranges behind an internal scrollbar (issue #5080).
             */}
            <div
              role="radiogroup"
              aria-label={translator.translateText("Time range")}
              className={moments ? "max-h-80 overflow-y-auto py-1" : "py-1"}
            >
              {showQuickApplyCustom && parsedShorthand ? (
                <div className="mb-1 border-b border-gray-100 pb-1">
                  <button
                    type="button"
                    role="radio"
                    aria-checked={false}
                    data-testid={`${props.dataTestIdPrefix}-quick-apply`}
                    className={`flex w-full flex-col items-start px-3 py-1.5 text-start text-sm transition-colors ${optionStateClassName(
                      false,
                      "quick-apply",
                    )}`}
                    onClick={() => {
                      props.onChange(parsedShorthand.value);
                      setIsOpen(false);
                    }}
                  >
                    <span className="font-medium text-indigo-700">
                      {translator.translateTemplate("Apply “{{input}}”", {
                        input: trimmedQuery,
                      })}
                    </span>
                    <span className="text-xs font-normal text-gray-500">
                      {renderTimeRangeDetail(quickApplyDetail)}
                    </span>
                  </button>
                </div>
              ) : null}

              {showDefaultOption && props.defaultRange ? (
                <div className="mb-1 border-b border-gray-100 pb-1">
                  <button
                    type="button"
                    role="radio"
                    aria-checked={
                      Boolean(props.isOnDefaultRange) && !selectedMoment
                    }
                    data-testid={`${props.dataTestIdPrefix}-default-option`}
                    className={`flex w-full items-center px-3 py-1.5 text-start text-sm transition-colors ${optionStateClassName(
                      Boolean(props.isOnDefaultRange) && !selectedMoment,
                      "default",
                    )}`}
                    onClick={() => {
                      props.onDefaultRangeSelect?.();
                      setIsOpen(false);
                    }}
                  >
                    {defaultChoiceLabel}
                  </button>
                </div>
              ) : null}

              {moments && filteredMoments.length > 0 ? (
                <>
                  {/*
                   * The ranges anchored on the page first, each with the
                   * window it covers, then the presets relative to now.
                   */}
                  <p className={headingClassName}>
                    {translator.translateText(moments.heading)}
                  </p>
                  {filteredMoments.map(
                    (option: TimeRangePickerMomentOption) => {
                      const isActive: boolean =
                        selectedMoment?.id === option.id;

                      return (
                        <button
                          key={`moment-${option.id}`}
                          type="button"
                          role="radio"
                          aria-checked={isActive}
                          data-testid={`${props.dataTestIdPrefix}-moment-${option.id}`}
                          className={`flex w-full flex-col items-start px-3 py-1.5 text-start text-sm transition-colors ${optionStateClassName(
                            isActive,
                            `moment-${option.id}`,
                          )}`}
                          onClick={() => {
                            moments.onSelect(option.id);
                            setIsOpen(false);
                          }}
                        >
                          <span>{translator.translateText(option.label)}</span>
                          {option.detail ? (
                            <span
                              className={`text-xs font-normal ${
                                isActive ? "text-indigo-600" : "text-gray-500"
                              }`}
                            >
                              {renderTimeRangeDetail(option.detail)}
                            </span>
                          ) : null}
                        </button>
                      );
                    },
                  )}
                  {filteredPresets.length > 0 ? (
                    <p
                      className={`${headingClassName} mt-1 border-t border-gray-100`}
                    >
                      {translator.translateText(moments.presetsHeading)}
                    </p>
                  ) : null}
                </>
              ) : null}

              <div
                className={
                  !moments && !normalizedQuery && filteredPresets.length > 1
                    ? "grid grid-cols-2 gap-0.5 px-1"
                    : ""
                }
              >
                {filteredPresets.map((option: TimeRangePickerPresetOption) => {
                  const isActive: boolean =
                    !selectedMoment &&
                    !(hasDefaultChoice && props.isOnDefaultRange) &&
                    props.value.range === option.range;
                  const isGridItem: boolean =
                    !moments && !normalizedQuery && filteredPresets.length > 1;

                  return (
                    <button
                      key={option.range}
                      type="button"
                      role="radio"
                      aria-checked={isActive}
                      className={`flex w-full items-center text-start text-sm transition-colors ${
                        isGridItem ? "rounded-md px-2 py-1.5" : "px-3 py-1.5"
                      } ${optionStateClassName(
                        isActive,
                        `preset-${option.range}`,
                      )}`}
                      onClick={() => {
                        handlePresetSelect(option.range);
                      }}
                    >
                      {translator.translateText(option.label)}
                    </button>
                  );
                })}
              </div>

              {/* Custom option — opens the editor in a modal */}
              {showCustomOption ? (
                <div
                  className={
                    moments ? "" : "mt-1 border-t border-gray-100 pt-1"
                  }
                >
                  <button
                    type="button"
                    role="radio"
                    aria-checked={
                      !selectedMoment &&
                      !(hasDefaultChoice && props.isOnDefaultRange) &&
                      props.value.range === TimeRange.CUSTOM
                    }
                    data-testid={`${props.dataTestIdPrefix}-custom-option`}
                    className={`flex w-full items-center px-3 py-1.5 text-start text-sm transition-colors ${optionStateClassName(
                      !selectedMoment &&
                        !(hasDefaultChoice && props.isOnDefaultRange) &&
                        props.value.range === TimeRange.CUSTOM,
                      "custom",
                    )}`}
                    onClick={openCustomModal}
                  >
                    {translator.translateText(CUSTOM_RANGE_OPTION_LABEL)}
                  </button>
                </div>
              ) : null}
            </div>
          </div>
        </LayeredPopover>
      )}

      {customSeedValue && (
        <CustomTimeRangeModal
          initialValue={customSeedValue}
          onClose={() => {
            setCustomSeedValue(null);
          }}
          onSave={(startAndEndDate: InBetween<Date>) => {
            setCustomSeedValue(null);
            props.onChange({
              range: TimeRange.CUSTOM,
              startAndEndDate: startAndEndDate,
            });
          }}
        />
      )}
    </div>
  );
};

export default TimeRangePickerDropdown;
