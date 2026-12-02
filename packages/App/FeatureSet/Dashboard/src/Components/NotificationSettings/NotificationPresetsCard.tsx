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
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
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
    <div data-testid="notification-presets-card">
      <Card
        title="Quick Presets"
        description="Apply a preset across every notification event in one click, then fine-tune any row below."
      >
        <div className="space-y-3">
          {error ? <ErrorMessage message={error} /> : <></>}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
            {NOTIFICATION_PRESETS.map(
              (preset: NotificationPresetDefinition) => {
                const isActive: boolean = activePresetId === preset.id;
                const isApplying: boolean = applyingPresetId === preset.id;

                return (
                  <div
                    key={preset.id}
                    data-testid={`notification-preset-${preset.id}`}
                    className={`flex flex-col justify-between rounded-lg border p-3.5 ${
                      isActive
                        ? "border-indigo-300 bg-indigo-50/40"
                        : "border-gray-200 bg-white"
                    }`}
                  >
                    <div>
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-1.5 min-w-0">
                          <Icon
                            icon={preset.icon}
                            className="h-4 w-4 shrink-0 text-gray-500"
                          />
                          <span className="text-sm font-medium text-gray-900">
                            {translator.translateText(preset.title)}
                          </span>
                        </div>
                        {isActive ? (
                          <Pill
                            text="Active"
                            tone={PillTone.Success}
                            isDotHidden={true}
                          />
                        ) : (
                          <></>
                        )}
                      </div>
                      <p className="mt-1.5 text-xs text-gray-500">
                        {translator.translateText(preset.description)}
                      </p>
                    </div>

                    <div className="mt-3">
                      <Button
                        title={isActive ? "Active" : "Apply"}
                        buttonStyle={ButtonStyleType.OUTLINE}
                        buttonSize={ButtonSize.Small}
                        isLoading={isApplying}
                        disabled={isActive || Boolean(applyingPresetId)}
                        dataTestId={`apply-notification-preset-${preset.id}`}
                        onClick={() => {
                          void handleApplyPreset(preset);
                        }}
                      />
                    </div>
                  </div>
                );
              },
            )}
          </div>
        </div>
      </Card>
    </div>
  );
};

export default NotificationPresetsCard;
