import React, { FunctionComponent, ReactElement } from "react";
import Pill, { PillSize } from "../../Pill/Pill";
import { PillTone } from "../../Pill/PillTone";
import Button, { ButtonSize, ButtonStyleType } from "../../Button/Button";
import IconProp from "../../../../Types/Icon/IconProp";

export interface TelemetryLivePausedBannerProps {
  onResume?: (() => void) | undefined;
}

export const LIVE_PAUSED_BANNER_TEST_ID: string = "live-paused-banner";
export const LIVE_RESUME_BUTTON_TEST_ID: string = "live-resume-button";

const TelemetryLivePausedBanner: FunctionComponent<
  TelemetryLivePausedBannerProps
> = (props: TelemetryLivePausedBannerProps): ReactElement => {
  return (
    <div
      role="status"
      aria-live="polite"
      data-testid={LIVE_PAUSED_BANNER_TEST_ID}
      className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-100 bg-gray-50/70 px-4 py-2"
    >
      <div className="flex flex-wrap items-center gap-2">
        <Pill
          text="Live paused while inspecting"
          tone={PillTone.Paused}
          size={PillSize.Normal}
        />
        {props.onResume && (
          <Button
            title="Resume"
            icon={IconProp.Play}
            buttonStyle={ButtonStyleType.LINK}
            buttonSize={ButtonSize.Small}
            dataTestId={LIVE_RESUME_BUTTON_TEST_ID}
            onClick={props.onResume}
          />
        )}
      </div>
    </div>
  );
};

export default TelemetryLivePausedBanner;
