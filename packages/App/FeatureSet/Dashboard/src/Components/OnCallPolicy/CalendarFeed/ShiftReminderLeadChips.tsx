import {
  LeadTimeValidation,
  REMINDER_PRESETS,
  ReminderPreset,
  formatLeadTime,
  validateCustomLeadMinutes,
} from "./CalendarFeedUtil";
import UserOnCallShiftReminder from "Common/Models/DatabaseModels/UserOnCallShiftReminder";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import { withDurationWordsHeld } from "Common/Types/NoBreakSpaces";
import ObjectID from "Common/Types/ObjectID";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import API from "Common/UI/Utils/API/API";
import { getDialogWhatFailed } from "Common/UI/Utils/DialogWhatFailed";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Interactive lead-time chips ("1 week", "1 day", "1 hour", "15 min", "+ Custom")
 * backed by one UserOnCallShiftReminder row each. Shared between the
 * "Remind me before shifts" card on Calendar Feed and the inline detail under
 * "Before my on-call shift starts" on Notification Settings -> On-Call (#11840).
 */
export interface ComponentProps {
  projectId: ObjectID | null;
  userId: ObjectID | null;
  // Compact styling for inline placement inside a NotificationMatrix row.
  isCompact?: boolean | undefined;
  // In compact mode, warn if channels are on while every lead chip is off.
  hasEnabledChannel?: boolean | undefined;
  // Optional wrapper (e.g. NotificationMatrix's onSaving) for save status.
  onSaving?: (<T>(save: Promise<T>) => Promise<T>) | undefined;
}

const ShiftReminderLeadChips: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [reminders, setReminders] = useState<Array<UserOnCallShiftReminder>>(
    [],
  );
  const [busyMinutes, setBusyMinutes] = useState<number | null>(null);
  const [showCustomModal, setShowCustomModal] = useState<boolean>(false);
  const [customValue, setCustomValue] = useState<string>("");
  const [customError, setCustomError] = useState<string>("");
  const [isSavingCustom, setIsSavingCustom] = useState<boolean>(false);

  const fetchReminders: () => Promise<
    Array<UserOnCallShiftReminder>
  > = async (): Promise<Array<UserOnCallShiftReminder>> => {
    if (!props.projectId || !props.userId) {
      return [];
    }

    const result: ListResult<UserOnCallShiftReminder> =
      await ModelAPI.getList<UserOnCallShiftReminder>({
        modelType: UserOnCallShiftReminder,
        query: {
          projectId: props.projectId,
          userId: props.userId,
        },
        select: {
          _id: true,
          minutesBeforeShift: true,
        },
        sort: {
          minutesBeforeShift: SortOrder.Descending,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    return Array.isArray(result?.data) ? result.data : [];
  };

  const load: () => Promise<void> = async (): Promise<void> => {
    if (!props.projectId || !props.userId) {
      setIsLoading(false);
      return;
    }

    setIsLoading(true);
    setError("");

    try {
      const data: Array<UserOnCallShiftReminder> = await fetchReminders();
      setReminders(data);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    let isCancelled: boolean = false;

    const run: () => Promise<void> = async (): Promise<void> => {
      if (!props.projectId || !props.userId) {
        setIsLoading(false);
        return;
      }

      setIsLoading(true);
      setError("");

      try {
        const data: Array<UserOnCallShiftReminder> = await fetchReminders();
        if (!isCancelled) {
          setReminders(data);
        }
      } catch (err) {
        if (!isCancelled) {
          setError(API.getFriendlyMessage(err));
        }
      } finally {
        if (!isCancelled) {
          setIsLoading(false);
        }
      }
    };

    run().catch(() => {
      // run routes every failure into the error state.
    });

    return () => {
      isCancelled = true;
    };
  }, [props.projectId?.toString(), props.userId?.toString()]);

  const findReminder: (
    minutes: number,
  ) => UserOnCallShiftReminder | undefined = (
    minutes: number,
  ): UserOnCallShiftReminder | undefined => {
    return reminders.find((reminder: UserOnCallShiftReminder): boolean => {
      return Number(reminder.minutesBeforeShift) === minutes;
    });
  };

  const trackSave: <T>(save: Promise<T>) => Promise<T> = <T,>(
    save: Promise<T>,
  ): Promise<T> => {
    return props.onSaving ? props.onSaving(save) : save;
  };

  const addReminder: (minutes: number) => Promise<void> = async (
    minutes: number,
  ): Promise<void> => {
    if (!props.projectId) {
      return;
    }

    const reminder: UserOnCallShiftReminder = new UserOnCallShiftReminder();
    reminder.projectId = props.projectId;
    /*
     * userId is left for the service to default to the session user - the
     * service refuses a userId that is not the caller's anyway.
     */
    reminder.minutesBeforeShift = minutes;

    await ModelAPI.create<UserOnCallShiftReminder>({
      model: reminder,
      modelType: UserOnCallShiftReminder,
    });
  };

  const removeReminder: (
    reminder: UserOnCallShiftReminder,
  ) => Promise<void> = async (
    reminder: UserOnCallShiftReminder,
  ): Promise<void> => {
    if (!reminder.id) {
      return;
    }

    await ModelAPI.deleteItem<UserOnCallShiftReminder>({
      modelType: UserOnCallShiftReminder,
      id: reminder.id,
    });
  };

  const toggle: (minutes: number) => Promise<void> = async (
    minutes: number,
  ): Promise<void> => {
    setBusyMinutes(minutes);
    setError("");

    try {
      const existing: UserOnCallShiftReminder | undefined =
        findReminder(minutes);

      await trackSave(
        existing ? removeReminder(existing) : addReminder(minutes),
      );

      await load();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setBusyMinutes(null);
    }
  };

  const saveCustom: () => Promise<void> = async (): Promise<void> => {
    const validation: LeadTimeValidation =
      validateCustomLeadMinutes(customValue);

    if (validation.error || validation.minutes === null) {
      /*
       * Looked up by its English, which keeps its plain spaces; the English
       * a reader is shown holds "15 minutes" together, as every wording of
       * it does (NoBreakSpaces, #8695).
       */
      setCustomError(
        withDurationWordsHeld(
          translateString(validation.error || "") || validation.error || "",
        ),
      );
      return;
    }

    if (findReminder(validation.minutes)) {
      setCustomError(
        translateString("You already have a reminder at that lead time.") ||
          "You already have a reminder at that lead time.",
      );
      return;
    }

    setIsSavingCustom(true);
    setCustomError("");

    try {
      await trackSave(addReminder(validation.minutes));
      setShowCustomModal(false);
      setCustomValue("");
      await load();
    } catch (err) {
      setCustomError(API.getFriendlyMessage(err));
    } finally {
      setIsSavingCustom(false);
    }
  };

  const presetMinutes: Array<number> = REMINDER_PRESETS.map(
    (preset: ReminderPreset): number => {
      return preset.minutes;
    },
  );

  const customReminders: Array<UserOnCallShiftReminder> = reminders.filter(
    (reminder: UserOnCallShiftReminder): boolean => {
      return !presetMinutes.includes(Number(reminder.minutesBeforeShift));
    },
  );

  const chipSizeClassName: string = props.isCompact
    ? "px-2.5 py-0.5 text-xs font-medium"
    : "px-3 py-1 text-sm";

  const renderChip: (data: {
    minutes: number;
    label: string;
    isOn: boolean;
  }) => ReactElement = (data: {
    minutes: number;
    label: string;
    isOn: boolean;
  }): ReactElement => {
    const isBusy: boolean = busyMinutes === data.minutes;

    return (
      <button
        key={data.minutes}
        type="button"
        data-testid={`shift-reminder-chip-${data.minutes}`}
        aria-pressed={data.isOn}
        disabled={isBusy || !props.projectId || !props.userId}
        onClick={() => {
          toggle(data.minutes).catch(() => {
            // toggle routes every failure into the error state.
          });
        }}
        className={`inline-flex items-center gap-1 rounded-full border ${chipSizeClassName} transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 [@media(pointer:coarse)]:min-h-11 ${
          data.isOn
            ? "border-indigo-600 bg-indigo-600 text-white hover:bg-indigo-500"
            : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
        } ${isBusy ? "opacity-60" : ""}`}
      >
        {data.isOn && <Icon icon={IconProp.Check} size={SizeProp.Small} />}
        <span>{data.label}</span>
      </button>
    );
  };

  if (isLoading) {
    return props.isCompact ? (
      <InlineValueSkeleton widthClassName="w-56" className="mt-2" />
    ) : (
      <DetailListSkeleton fields={2} columns={1} />
    );
  }

  return (
    <div
      className={props.isCompact ? "mt-2 space-y-1.5" : "space-y-3"}
      data-testid="shift-reminder-lead-chips"
    >
      {error && <ErrorMessage message={error} />}
      <div
        className={`flex flex-wrap items-center ${props.isCompact ? "gap-1.5" : "gap-2"}`}
      >
        {REMINDER_PRESETS.map((preset: ReminderPreset): ReactElement => {
          return renderChip({
            minutes: preset.minutes,
            label: translateString(preset.label) || preset.label,
            isOn: Boolean(findReminder(preset.minutes)),
          });
        })}
        {customReminders.map(
          (reminder: UserOnCallShiftReminder): ReactElement => {
            const minutes: number = Number(reminder.minutesBeforeShift);
            return renderChip({
              minutes: minutes,
              label: formatLeadTime(minutes, translateString),
              isOn: true,
            });
          },
        )}
        <button
          type="button"
          data-testid="shift-reminder-chip-custom"
          disabled={!props.projectId || !props.userId}
          onClick={() => {
            setCustomValue("");
            setCustomError("");
            setShowCustomModal(true);
          }}
          className={`inline-flex items-center gap-1 rounded-full border border-dashed border-gray-300 bg-white ${chipSizeClassName} text-gray-700 hover:bg-gray-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 [@media(pointer:coarse)]:min-h-11`}
        >
          <Icon icon={IconProp.Add} size={SizeProp.Small} />
          <span>{translateString("Custom")}</span>
        </button>
      </div>
      {props.isCompact &&
        !error &&
        reminders.length === 0 &&
        props.hasEnabledChannel && (
          <div
            className="text-xs text-gray-600"
            data-testid="shift-reminder-no-leads-hint"
          >
            {translateString(
              "Pick at least one lead time above to receive reminders.",
            )}
          </div>
        )}
      {showCustomModal && (
        <ConfirmModal
          title="Custom reminder"
          description={
            translateString(
              "How many minutes before a shift starts should the reminder be sent? Between 15 minutes and 14 days (20160 minutes).",
            ) || ""
          }
          submitButtonText="Add reminder"
          submitButtonType={ButtonStyleType.PRIMARY}
          isLoading={isSavingCustom}
          error={customError || undefined}
          /*
           * What failed is the Add reminder the person pressed, as its
           * button names it: the title names no action (#7680).
           */
          errorWhatFailed={getDialogWhatFailed(
            translator,
            translator.translateText("Add reminder") || "Add reminder",
          )}
          onClose={() => {
            setShowCustomModal(false);
          }}
          onSubmit={() => {
            saveCustom().catch(() => {
              // saveCustom routes every failure into the modal error.
            });
          }}
        >
          <div className="mt-3">
            <Input
              type={InputType.NUMBER}
              dataTestId="shift-reminder-custom-minutes"
              placeholder="90"
              value={customValue}
              onChange={(value: string) => {
                setCustomValue(value);
                setCustomError("");
              }}
              ariaLabel={
                translateString("Minutes before shift") ||
                "Minutes before shift"
              }
            />
          </div>
        </ConfirmModal>
      )}
    </div>
  );
};

export default ShiftReminderLeadChips;
