import LayerDateTimeFieldElement, {
  TIME_ZONE_NOTE_CLASS_NAME,
} from "./LayerDateTimeFieldElement";
import {
  RotationCadence,
  computeAlignedHandOffTime,
  ensureHandOffAtOrAfterStart,
  getHandOffClockPartsInTimezone,
  getHandOffDayInTimezone,
  getRotationCadence,
  getRotationForCadence,
  isWeeklyInterval,
} from "./LayerRotationUtil";
import { cloneScheduleLayer } from "./LayersDraft";
import LayerHolidaysField from "../HolidayCalendar/LayerHolidaysField";
import { HolidayCalendarChoice } from "../HolidayCalendar/UseHolidayCalendars";
import RestrictionTimesFieldElement, {
  getDayOfWeekMenuOptions,
  getShownTimezone,
} from "./RestrictionTimesFieldElement";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import DayOfWeek from "Common/Types/Day/DayOfWeek";
import Recurring from "Common/Types/Events/Recurring";
import { JSONObject } from "Common/Types/JSON";
import RestrictionTimes, {
  RestrictionType,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import TimezoneAlias from "Common/Types/TimezoneAlias";
import Typeof from "Common/Types/Typeof";
import Dropdown, {
  DropdownOption,
} from "Common/UI/Components/Dropdown/Dropdown";
import RecurringFieldElement from "Common/UI/Components/Events/RecurringFieldElement";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import TimePicker from "Common/UI/Components/TimePicker/Index";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";

export interface LayerConfigValidationErrors {
  name?: string | undefined;
  handOffTime?: string | undefined;
  restrictionTimes?: string | undefined;
}

export interface ComponentProps {
  layer: OnCallDutyPolicyScheduleLayer;
  /*
   * Schedule timezone — rotation start, hand-off and restriction times are all
   * entered/displayed/enforced as wall-clock in it (audit F1). All three route
   * through the same re-anchoring so "what you type" matches "what the engine
   * enforces" regardless of the configuring admin's browser zone.
   */
  timezone?: string | undefined;
  onLayerChange: (layer: OnCallDutyPolicyScheduleLayer) => void;
  /*
   * Put the cursor in Layer name when the form opens: for a layer just made
   * with Add Layer, to be named right away. Every other layer's form leaves
   * focus and the page's scroll where they are (#7812): the page opens its
   * first layer by itself, and a form that took focus scrolled the window
   * down to that layer's name, past the header and the people in the layer.
   */
  focusesNameOnOpen?: boolean | undefined;
  disabled?: boolean | undefined;
  validationErrors?: LayerConfigValidationErrors | undefined;
  /*
   * The project's holiday calendars, for the layer's Holidays menu (#12639);
   * null while they are read. Left out, the menu is not shown.
   */
  holidayCalendars?: Array<HolidayCalendarChoice> | null | undefined;
}

/*
 * A LAYER IS SAVED WITH THE DAYS ITS WINDOWS SHOW (#11455). A weekly
 * window's menus show the days it is on call - the days its times fall on
 * (getShownDay) - and Save stores those days with it, so a window whose
 * times fall on other days than it was saved with keeps paging where it
 * does until a person picks other days, and the server's check of a
 * window's days takes it. A window that already agrees is saved as it is.
 */
export const withDaysShown: (
  layer: OnCallDutyPolicyScheduleLayer,
  timezone: string | undefined,
) => OnCallDutyPolicyScheduleLayer = (
  layer: OnCallDutyPolicyScheduleLayer,
  timezone: string | undefined,
): OnCallDutyPolicyScheduleLayer => {
  if (!layer.restrictionTimes) {
    return layer;
  }

  let restrictionTimes: RestrictionTimes;

  try {
    restrictionTimes = RestrictionTimes.fromJSON(
      layer.restrictionTimes as RestrictionTimes | JSONObject,
    );
  } catch {
    return layer;
  }

  const stamped: RestrictionTimes = WeeklyWindowDays.withDaysOfTheirTimes(
    restrictionTimes,
    getShownTimezone(timezone),
  );

  if (stamped !== restrictionTimes) {
    layer.restrictionTimes = stamped;
  }

  return layer;
};

/*
 * Validates a layer's draft settings before unified Save (and for live inline
 * feedback). Kept pure so both LayerConfigForm and Layers' unified save bar
 * enforce identical rules.
 */
export const validateLayerConfig: (
  layer: OnCallDutyPolicyScheduleLayer,
  translator: Translator,
) => LayerConfigValidationErrors = (
  layer: OnCallDutyPolicyScheduleLayer,
  translator: Translator,
): LayerConfigValidationErrors => {
  const errors: LayerConfigValidationErrors = {};

  if (!layer.name || layer.name.toString().trim().length === 0) {
    errors.name = translator.translateTemplate("Layer name is required.");
  }

  if (layer.startsAt && layer.handOffTime) {
    const start: Date = OneUptimeDate.getStartOfMinute(
      OneUptimeDate.fromString(layer.startsAt),
    );
    const handoff: Date = OneUptimeDate.getStartOfMinute(
      OneUptimeDate.fromString(layer.handOffTime),
    );

    if (OneUptimeDate.isBefore(handoff, start)) {
      errors.handOffTime = translator.translateTemplate(
        "The first hand-off time must be at or after the rotation start.",
      );
    }
  }

  if (layer.restrictionTimes) {
    let parsed: RestrictionTimes | null = null;

    try {
      parsed = RestrictionTimes.fromJSON(
        layer.restrictionTimes as RestrictionTimes | JSONObject,
      );
    } catch {
      parsed = null;
    }

    if (
      parsed &&
      parsed.restrictionType === RestrictionType.Daily &&
      parsed.dayRestrictionTimes &&
      parsed.dayRestrictionTimes.startTime &&
      parsed.dayRestrictionTimes.endTime
    ) {
      const restrictionStart: Date = OneUptimeDate.fromString(
        parsed.dayRestrictionTimes.startTime,
      );
      const restrictionEnd: Date = OneUptimeDate.fromString(
        parsed.dayRestrictionTimes.endTime,
      );

      if (
        restrictionStart.getHours() === restrictionEnd.getHours() &&
        restrictionStart.getMinutes() === restrictionEnd.getMinutes() &&
        restrictionStart.getSeconds() === restrictionEnd.getSeconds()
      ) {
        errors.restrictionTimes = translator.translateTemplate(
          "From and To cannot be the same time. Choose a longer window, or 24/7 to be on call around the clock.",
        );
      }
    }

    if (
      parsed &&
      parsed.restrictionType === RestrictionType.Weekly &&
      (!parsed.weeklyRestrictionTimes ||
        parsed.weeklyRestrictionTimes.length === 0)
    ) {
      errors.restrictionTimes = translator.translateTemplate(
        "Select at least one day or active window, or choose 24/7 to be on call around the clock.",
      );
    }
  }

  return errors;
};

/*
 * Live-editing configuration form for a schedule layer. Every change updates
 * the schedule's unified draft immediately (feeding the live Final Schedule
 * preview and saved together via the bottom Save bar — no separate per-layer
 * Save Layer button).
 */
const LayerConfigForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const baseId: string = useId();
  const layer: OnCallDutyPolicyScheduleLayer = props.layer;

  const derivedCadence: RotationCadence = getRotationCadence(layer.rotation);
  const [selectedCadence, setSelectedCadence] =
    useState<RotationCadence>(derivedCadence);

  useEffect(() => {
    setSelectedCadence(getRotationCadence(layer.rotation));
  }, [
    layer.rotation?.intervalType,
    layer.rotation?.intervalCount?.toNumber?.(),
  ]);

  const inlineErrors: LayerConfigValidationErrors =
    props.validationErrors || validateLayerConfig(layer, translator);

  const emitChange: (
    mutate: (draft: OnCallDutyPolicyScheduleLayer) => void,
  ) => void = (
    mutate: (draft: OnCallDutyPolicyScheduleLayer) => void,
  ): void => {
    const next: OnCallDutyPolicyScheduleLayer = cloneScheduleLayer(layer);
    mutate(next);
    props.onLayerChange(next);
  };

  const dayOptions: Array<DropdownOption> = getDayOfWeekMenuOptions(translator);

  const currentHandOffDay: DayOfWeek = getHandOffDayInTimezone(
    layer.handOffTime,
    props.timezone,
  );
  const currentHandOffDayOption: DropdownOption | undefined = dayOptions.find(
    (option: DropdownOption): boolean => {
      return option.value === currentHandOffDay;
    },
  );

  const currentHandOffClock: { hour: number; minute: number } =
    getHandOffClockPartsInTimezone(layer.handOffTime, props.timezone);

  const handOffTimePickerValue: string = OneUptimeDate.toString(
    OneUptimeDate.getDateWithCustomTime({
      hours: currentHandOffClock.hour,
      minutes: currentHandOffClock.minute,
      seconds: 0,
    }),
  );

  const cadenceOptions: Array<{
    value: RotationCadence;
    label: string;
    testId: string;
  }> = [
    {
      value: RotationCadence.Daily,
      label: translationKey("Daily"),
      testId: "rotation-cadence-daily",
    },
    {
      value: RotationCadence.Weekly,
      label: translationKey("Weekly"),
      testId: "rotation-cadence-weekly",
    },
    {
      value: RotationCadence.Custom,
      label: translationKey("Custom"),
      testId: "rotation-cadence-custom",
    },
  ];

  const showHandOffDay: boolean = isWeeklyInterval(layer.rotation);

  const nameLabelId: string = `${baseId}-name-label`;
  const nameHelpId: string = `${baseId}-name-help`;
  const descriptionLabelId: string = `${baseId}-description-label`;
  const effectiveFromLabelId: string = `${baseId}-effective-from-label`;
  const effectiveFromHelpId: string = `${baseId}-effective-from-help`;
  const handOffDayLabelId: string = `${baseId}-handoff-day-label`;
  const handOffTimeLabelId: string = `${baseId}-handoff-time-label`;

  const descriptionText: string = layer.description?.toString() || "";
  const effectiveFromDisplay: string | undefined = layer.startsAt
    ? OneUptimeDate.getDateAsFormattedStringInTimezone({
        date: OneUptimeDate.fromString(layer.startsAt),
        timezone: props.timezone,
        showWeekday: true,
        hideZone: true,
      })
    : undefined;

  return (
    <div
      id={`layer-configuration-${layer.id?.toString() || "new"}`}
      data-testid="layer-config-form"
      className="space-y-6"
    >
      {/* Section 1: Layer details */}
      <div className="space-y-4">
        <div>
          <h4 className="text-sm font-semibold text-gray-900">
            {translator.translateText("Layer details")}
          </h4>
        </div>

        <div>
          <FieldLabelElement
            id={nameLabelId}
            htmlFor={`${baseId}-name-input`}
            title="Layer name"
            description="What the layer covers."
            descriptionId={nameHelpId}
            required={true}
          />
          <div className="mt-1.5">
            <Input
              id={`${baseId}-name-input`}
              dataTestId="layer-name-input"
              ariaLabelledby={nameLabelId}
              ariaDescribedby={nameHelpId}
              type={InputType.TEXT}
              value={layer.name?.toString() || ""}
              placeholder="e.g. Weekday Primary"
              autoFocus={Boolean(props.focusesNameOnOpen)}
              disabled={props.disabled}
              error={inlineErrors.name}
              onChange={(value: string) => {
                emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                  draft.name = value;
                });
              }}
            />
          </div>
        </div>
      </div>

      {/* Section 2: Rotation schedule */}
      <div className="space-y-4 border-t border-gray-200 pt-5">
        <div>
          <h4 className="text-sm font-semibold text-gray-900">
            {translator.translateText("Rotation schedule")}
          </h4>
          <p className="mt-0.5 text-sm text-gray-500">
            {translator.translateText(
              "When turns start, and how long each lasts.",
            )}
          </p>
        </div>

        {/* Cadence selector: Daily / Weekly / Custom */}
        <div>
          <FieldLabelElement
            title="Cadence"
            description="How long each turn lasts."
            required={true}
          />
          <div
            className="mt-1.5 flex flex-wrap gap-1.5"
            role="group"
            aria-label={translator.translateText("Cadence")}
          >
            {cadenceOptions.map(
              (option: {
                value: RotationCadence;
                label: string;
                testId: string;
              }): ReactElement => {
                const isSelected: boolean = selectedCadence === option.value;

                return (
                  <button
                    key={option.value}
                    type="button"
                    aria-pressed={isSelected}
                    disabled={props.disabled}
                    data-testid={option.testId}
                    onClick={() => {
                      setSelectedCadence(option.value);
                      const nextRotation: Recurring = getRotationForCadence(
                        option.value,
                        layer.rotation,
                      );
                      emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                        draft.rotation = nextRotation;
                        draft.handOffTime = computeAlignedHandOffTime({
                          startsAt: draft.startsAt,
                          rotation: nextRotation,
                          handOffDay: currentHandOffDay,
                          hour: currentHandOffClock.hour,
                          minute: currentHandOffClock.minute,
                          timezone: props.timezone,
                        });
                      });
                    }}
                    className={`rounded-md border px-3 py-1.5 text-sm font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                      isSelected
                        ? "border-indigo-500 bg-indigo-50 text-indigo-700"
                        : "border-gray-200 bg-white text-gray-700 hover:bg-gray-50"
                    }`}
                  >
                    {translator.translateText(option.label)}
                  </button>
                );
              },
            )}
          </div>
        </div>

        {selectedCadence === RotationCadence.Custom && (
          <div data-testid="rotation-custom-interval">
            <FieldLabelElement title="Rotate every" required={true} />
            <div className="mt-1.5">
              <RecurringFieldElement
                initialValue={layer.rotation}
                onChange={(value: Recurring) => {
                  emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                    draft.rotation = Recurring.fromJSON(value.toJSON());
                    if (draft.startsAt && draft.handOffTime) {
                      const aligned: Date | undefined =
                        ensureHandOffAtOrAfterStart({
                          startsAt: draft.startsAt,
                          handOffTime: draft.handOffTime,
                          rotation: draft.rotation,
                          timezone: props.timezone,
                        });
                      if (aligned) {
                        draft.handOffTime = aligned;
                      }
                    }
                  });
                }}
              />
            </div>
          </div>
        )}

        {/* Handoff day & time */}
        <div>
          <FieldLabelElement
            title={showHandOffDay ? "Handoff day and time" : "Handoff time"}
            description="When each turn passes to the next person."
            required={true}
          />
          <div className="mt-1.5 flex flex-wrap items-end gap-x-4 gap-y-3">
            {showHandOffDay && (
              <div className="min-w-[10rem]">
                <p
                  id={handOffDayLabelId}
                  className="mb-1 text-xs font-medium text-gray-500"
                >
                  {translator.translateText("Day")}
                </p>
                <Dropdown
                  ariaLabelledby={handOffDayLabelId}
                  isClearable={false}
                  options={dayOptions}
                  value={currentHandOffDayOption}
                  onChange={(value: unknown) => {
                    if (!value || Array.isArray(value)) {
                      return;
                    }
                    const pickedDay: DayOfWeek = value.toString() as DayOfWeek;
                    emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                      draft.handOffTime = computeAlignedHandOffTime({
                        startsAt: draft.startsAt,
                        rotation: draft.rotation,
                        handOffDay: pickedDay,
                        hour: currentHandOffClock.hour,
                        minute: currentHandOffClock.minute,
                        timezone: props.timezone,
                      });
                    });
                  }}
                />
              </div>
            )}
            <div>
              <p
                id={handOffTimeLabelId}
                className="mb-1 text-xs font-medium text-gray-500"
              >
                {translator.translateText("Time")}
              </p>
              <TimePicker
                ariaLabelledby={handOffTimeLabelId}
                value={handOffTimePickerValue}
                onChange={(value: unknown) => {
                  let date: Date = OneUptimeDate.getCurrentDate();
                  if (value instanceof Date) {
                    date = value;
                  } else if (typeof value === Typeof.String) {
                    date = OneUptimeDate.fromString(value as string);
                  }

                  const storedInScheduleTz: Date = props.timezone
                    ? OneUptimeDate.getInstantFromLocalWallClockInTimezone(
                        date,
                        props.timezone,
                      )
                    : date;
                  const pickedClock: { hour: number; minute: number } =
                    getHandOffClockPartsInTimezone(
                      storedInScheduleTz,
                      props.timezone,
                    );

                  emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                    draft.handOffTime = computeAlignedHandOffTime({
                      startsAt: draft.startsAt,
                      rotation: draft.rotation,
                      handOffDay: currentHandOffDay,
                      hour: pickedClock.hour,
                      minute: pickedClock.minute,
                      timezone: props.timezone,
                    });
                  });
                }}
              />
            </div>
          </div>
          <p className={TIME_ZONE_NOTE_CLASS_NAME}>
            {props.timezone
              ? translator.translateTemplate(
                  "This time is in the schedule's timezone: {{timezone}}.",
                  {
                    timezone: TimezoneAlias.getCanonicalTimezone(
                      props.timezone,
                    ),
                  },
                )
              : translator.translateTemplate(
                  "This time is in your local timezone: {{timezone}}.",
                  { timezone: OneUptimeDate.getCurrentTimezoneString() },
                )}
          </p>
          {inlineErrors.handOffTime && (
            <FieldError message={inlineErrors.handOffTime} announce="none" />
          )}
        </div>
      </div>

      {/* Section 3: Active hours */}
      <div className="space-y-3 border-t border-gray-200 pt-5">
        <div>
          <h4 className="text-sm font-semibold text-gray-900">
            {translator.translateText("Active hours")}
          </h4>
          <p className="mt-0.5 text-sm text-gray-500">
            {translator.translateText(
              "Limit the hours this layer is on call. Outside these hours, lower layers take over.",
            )}
          </p>
        </div>

        {/*
         * One choice under the section's own words: 24/7, a preset, or
         * Custom (#13777). A "Restrictions" label over it named, in the
         * engine's word, what the heading already says.
         */}
        <RestrictionTimesFieldElement
          value={layer.restrictionTimes}
          timezone={props.timezone}
          marksWindowsToCheck={true}
          error={inlineErrors.restrictionTimes}
          onChange={(value: RestrictionTimes) => {
            emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
              draft.restrictionTimes = value;
            });
          }}
        />

        {props.holidayCalendars !== undefined && (
          <LayerHolidaysField
            calendars={props.holidayCalendars}
            value={layer.holidayCalendarId}
            disabled={props.disabled}
            onChange={(holidayCalendarId: ObjectID | null) => {
              emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                draft.holidayCalendarId = (holidayCalendarId ||
                  undefined) as ObjectID;
              });
            }}
          />
        )}
      </div>

      {/* Folded More fields: Description & Effective from */}
      <div className="border-t border-gray-200 pt-4">
        <FoldedSection
          title={MORE_FIELDS_SECTION_TITLE}
          defaultCollapsed={true}
          items={[
            {
              key: "description",
              title: "Description",
              isSet: Boolean(descriptionText),
            },
            {
              key: "startsAt",
              title: "Effective from",
              isSet: Boolean(effectiveFromDisplay),
              value: effectiveFromDisplay,
            },
          ]}
        >
          <div className="mt-4 space-y-4">
            <div>
              <FieldLabelElement
                id={descriptionLabelId}
                htmlFor={`${baseId}-description-input`}
                title="Description"
                required={false}
              />
              <div className="mt-1.5">
                <TextArea
                  id={`${baseId}-description-input`}
                  ariaLabelledby={descriptionLabelId}
                  value={descriptionText}
                  placeholder="What is this layer responsible for?"
                  autoGrow={true}
                  onChange={(value: string) => {
                    emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                      draft.description = value;
                    });
                  }}
                />
              </div>
            </div>

            <div>
              <FieldLabelElement
                id={effectiveFromLabelId}
                title="Effective from"
                description="When the first person in the layer goes on call."
                descriptionId={effectiveFromHelpId}
                required={false}
              />
              <div className="mt-1.5">
                <LayerDateTimeFieldElement
                  dataTestId="layer-effective-from"
                  ariaLabelledby={effectiveFromLabelId}
                  ariaDescribedby={effectiveFromHelpId}
                  value={layer.startsAt}
                  timezone={props.timezone}
                  onChange={(value: Date) => {
                    emitChange((draft: OnCallDutyPolicyScheduleLayer) => {
                      draft.startsAt = value;
                      const aligned: Date | undefined =
                        ensureHandOffAtOrAfterStart({
                          startsAt: value,
                          handOffTime: draft.handOffTime,
                          rotation: draft.rotation,
                          timezone: props.timezone,
                        });
                      if (aligned) {
                        draft.handOffTime = aligned;
                      }
                    });
                  }}
                />
              </div>
            </div>
          </div>
        </FoldedSection>
      </div>
    </div>
  );
};

export default LayerConfigForm;
