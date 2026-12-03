import { getHandDrawnLookClassName } from "../../Button/ButtonStates";
import React, { FunctionComponent, ReactElement } from "react";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import { formatCompactDuration } from "../../../../Utils/Milliseconds";
import { writeReaderTimeOfDay } from "../../../Utils/ReaderMoments";
import { LiveOptions } from "../types";

export const DEFAULT_LIVE_POLL_INTERVAL_MS: number = 10000;

export type TelemetryLiveToggleProps = LiveOptions;

const TelemetryLiveToggle: FunctionComponent<TelemetryLiveToggleProps> = (
  props: TelemetryLiveToggleProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const {
    isLive,
    isAutoPaused,
    pollIntervalMs,
    lastUpdatedAt,
    onToggle,
    isDisabled,
  } = props;

  const isPausedMidStream: boolean = Boolean(isLive && isAutoPaused);
  const isActivelyStreaming: boolean = Boolean(isLive && !isAutoPaused);

  const intervalSeconds: number = Math.max(
    1,
    Math.round((pollIntervalMs ?? DEFAULT_LIVE_POLL_INTERVAL_MS) / 1000),
  );
  const intervalLabel: string = formatCompactDuration(translator, {
    seconds: intervalSeconds,
  });

  const label: string = isActivelyStreaming
    ? translator.translateTemplate("Live · {{interval}}", {
        interval: intervalLabel,
      })
    : isPausedMidStream
      ? translator.translateText("Paused") || "Paused"
      : translator.translateText("Live") || "Live";

  const lastUpdatedText: string | null = lastUpdatedAt
    ? writeReaderTimeOfDay(lastUpdatedAt)
    : null;

  const title: string = isActivelyStreaming
    ? lastUpdatedText
      ? translator.translateTemplate(
          "Pause live updates · Last updated: {{time}}",
          { time: lastUpdatedText },
        )
      : translator.translateText("Pause live updates") || "Pause live updates"
    : isPausedMidStream
      ? lastUpdatedText
        ? translator.translateTemplate(
            "Live paused while inspecting · Last updated: {{time}}",
            { time: lastUpdatedText },
          )
        : translator.translateText("Live paused while inspecting") ||
          "Live paused while inspecting"
      : translator.translateText("Enable live updates") ||
        "Enable live updates";

  const stateClasses: string = isActivelyStreaming
    ? "border-emerald-300 bg-emerald-50 text-emerald-700 hover:bg-emerald-100"
    : isPausedMidStream
      ? "border-gray-300 bg-gray-100 text-gray-700 hover:bg-gray-200"
      : "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50";

  const dotElement: ReactElement = isActivelyStreaming ? (
    <span
      className="h-2 w-2 rounded-full bg-emerald-500 motion-safe:animate-pulse"
      aria-hidden="true"
    />
  ) : isPausedMidStream ? (
    <span
      className="h-2 w-2 rounded-full border-2 border-gray-500 bg-transparent"
      aria-hidden="true"
    />
  ) : (
    <span className="h-2 w-2 rounded-full bg-gray-300" aria-hidden="true" />
  );

  return (
    <button
      type="button"
      aria-pressed={isLive}
      data-live-state={
        isActivelyStreaming ? "live" : isPausedMidStream ? "paused" : "idle"
      }
      disabled={isDisabled}
      title={title}
      onClick={() => {
        if (isDisabled) {
          return;
        }
        onToggle(!isLive);
      }}
      className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium shadow-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-emerald-200 ${getHandDrawnLookClassName(
        {
          className: `cursor-pointer ${stateClasses}`,
          isLocked: isDisabled,
        },
      )}`}
    >
      {dotElement}
      <span>{label}</span>
    </button>
  );
};

export default TelemetryLiveToggle;
