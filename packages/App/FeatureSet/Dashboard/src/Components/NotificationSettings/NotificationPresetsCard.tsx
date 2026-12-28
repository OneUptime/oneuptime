import {
  EventChannelPlan,
  NOTIFICATION_PRESETS,
  NotificationPresetDefinition,
  NotificationPresetId,
  buildNotificationPresetPlan,
  detectActiveNotificationPreset,
} from "./NotificationPresets";
import { RowsByEvent } from "./useNotificationSettingRows";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

export interface ComponentProps {
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  rowsByEvent: RowsByEvent;
  applyBatch: (
    plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
  ) => Promise<number>;
}

const NotificationPresetsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [applyingPresetId, setApplyingPresetId] =
    useState<NotificationPresetId | null>(null);
  const [error, setError] = useState<string>("");

  const activePresetId: NotificationPresetId | null =
    detectActiveNotificationPreset({
      eventTypes: props.eventTypes,
      rowsByEvent: props.rowsByEvent,
    });

  const handleApplyPreset: (
    preset: NotificationPresetDefinition,
  ) => Promise<void> = async (
    preset: NotificationPresetDefinition,
  ): Promise<void> => {
    setApplyingPresetId(preset.id);
    setError("");

    try {
      const plan: Map<NotificationSettingEventType, EventChannelPlan> =
        buildNotificationPresetPlan({
          presetId: preset.id,
          eventTypes: props.eventTypes,
        });

      const changedCount: number = await props.applyBatch(plan);
      const presetTitle: string =
        translator.translateText(preset.title) || preset.title;

      if (changedCount === 0) {
        Toast.success(
          translator.translateTemplate(
            "Your settings already match {{preset}}.",
            { preset: presetTitle },
          ),
        );
      } else {
        Toast.success(
          translator.translateTemplate("Applied {{preset}} preset.", {
            preset: presetTitle,
          }),
        );
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setApplyingPresetId(null);
    }
  };

  return (
    <section
      aria-label={translator.translateText("Quick Presets")}
      data-testid="notification-presets-card"
      className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 border-b border-gray-100 px-4 py-3 md:px-5">
        <h2 className="text-sm font-semibold text-gray-900">
          {translator.translateText("Quick Presets")}
        </h2>
        <p className="text-xs text-gray-500">
          {translator.translateText(
            "Apply a preset across every notification event in one click, then fine-tune any row below.",
          )}
        </p>
      </div>
      {error ? (
        <div className="border-b border-gray-100 px-4 py-3 md:px-5">
          <ErrorMessage message={error} />
        </div>
      ) : (
        <></>
      )}
      <div className="grid grid-cols-1 gap-px bg-gray-200/80 sm:grid-cols-2 lg:grid-cols-4">
        {NOTIFICATION_PRESETS.map((preset: NotificationPresetDefinition) => {
          const isActive: boolean = activePresetId === preset.id;
          const isApplying: boolean = applyingPresetId === preset.id;
          const isLocked: boolean = Boolean(applyingPresetId) && !isApplying;
          const stateClassName: string = isActive
            ? "cursor-default"
            : getHandDrawnButtonStateClassName({
                isBusy: isApplying,
                isLocked: isLocked,
                hoverClassName: "cursor-pointer hover:bg-gray-50/70",
              });

          return (
            <div
              key={preset.id}
              data-testid={`notification-preset-${preset.id}`}
              className="flex bg-white"
            >
              <button
                type="button"
                aria-pressed={isActive}
                disabled={Boolean(applyingPresetId)}
                data-testid={`apply-notification-preset-${preset.id}`}
                onClick={() => {
                  if (!isActive && !applyingPresetId) {
                    void handleApplyPreset(preset);
                  }
                }}
                className={`group relative flex w-full flex-col items-start justify-start px-4 py-3.5 text-left transition-colors focus:outline-none focus-visible:z-10 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 ${
                  isActive ? "bg-indigo-50/50" : "bg-white"
                } ${stateClassName}`}
              >
                {isActive ? (
                  <span
                    aria-hidden="true"
                    className="absolute inset-x-0 top-0 h-0.5 bg-indigo-500"
                  />
                ) : (
                  <></>
                )}
                <div className="flex w-full items-center justify-between gap-2">
                  <span
                    aria-hidden="true"
                    className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md transition-colors ${
                      isActive
                        ? "bg-indigo-100 text-indigo-600"
                        : "bg-gray-100 text-gray-600 group-hover:bg-indigo-50 group-hover:text-indigo-600"
                    }`}
                  >
                    <Icon icon={preset.icon} className="h-3.5 w-3.5" />
                  </span>
                  <span className="shrink-0">
                    {isActive ? (
                      <Pill
                        text="Active"
                        tone={PillTone.Success}
                        isDotHidden={true}
                      />
                    ) : isApplying ? (
                      <span className="text-xs font-medium text-indigo-600">
                        {translator.translateText("Saving…")}
                      </span>
                    ) : (
                      <span
                        aria-hidden="true"
                        className="text-xs font-medium text-gray-500 transition-colors group-hover:text-indigo-600 group-focus-visible:text-indigo-600"
                      >
                        {translator.translateText("Apply")}
                      </span>
                    )}
                  </span>
                </div>
                <span
                  className={`mt-2.5 text-sm font-medium ${
                    isActive ? "text-indigo-950" : "text-gray-900"
                  }`}
                >
                  {translator.translateText(preset.title)}
                </span>
                <p className="mt-1 text-xs leading-relaxed text-gray-500">
                  {translator.translateText(preset.description)}
                </p>
              </button>
            </div>
          );
        })}
      </div>
    </section>
  );
};

export default NotificationPresetsCard;
