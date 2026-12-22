import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import {
  TemplateAround,
  translateTemplateAround,
} from "Common/UI/Utils/TranslateTemplate";
import {
  DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD,
  DEFAULT_FLAPPING_COOLDOWN_MINUTES,
  DEFAULT_FLAPPING_WINDOW_MINUTES,
} from "Common/Utils/Episode/EpisodeFlapping";
import {
  GROUPING_RULE_COPY,
  GroupingRuleTranslateFunction,
  parseFlappingAlertCount,
  parseFlappingMinutes,
} from "../../Utils/GroupingRule/GroupingRuleSetup";
import useGroupingRuleTranslate from "./GroupingRuleTranslate";
import React, { FunctionComponent, ReactElement, useId } from "react";

export interface FlappingSettingValue {
  enabled: boolean;
  alertCountThreshold: number | string;
  windowMinutes: number | string;
  cooldownMinutes: number | string;
}

export interface ComponentProps {
  enabled: boolean;
  alertCountThreshold: unknown;
  windowMinutes: unknown;
  cooldownMinutes: unknown;
  onChange: (value: FlappingSettingValue) => void;
  onBlur?: (() => void) | undefined;
  error?: string | undefined;
  dataTestId: string;
}

const toInputText: (value: unknown) => string = (value: unknown): string => {
  return value === undefined || value === null ? "" : String(value);
};

/*
 * Flapping detection & cooldown control for Alert Grouping Rules (issue #13248).
 * Keeps the form calm: one switch when off, and two concise inline sentences
 * (threshold + window, then cooldown) when turned on.
 */
const FlappingSettingField: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translate: GroupingRuleTranslateFunction = useGroupingRuleTranslate();
  const baseId: string = useId();
  const countId: string = `flapping-count-${baseId}`;
  const windowId: string = `flapping-window-${baseId}`;
  const cooldownId: string = `flapping-cooldown-${baseId}`;
  const errorId: string = `flapping-error-${baseId}`;

  const error: string | undefined = props.error
    ? translate(props.error)
    : undefined;

  const triggerSentence: string = translate(
    GROUPING_RULE_COPY.flappingTriggerSentence,
  );
  const countMarker: string = "{{count}}";
  const windowMarker: string = "{{window}}";
  const countIdx: number = triggerSentence.indexOf(countMarker);
  const windowIdx: number = triggerSentence.indexOf(windowMarker);

  const cooldownAround: TemplateAround = translateTemplateAround(
    GROUPING_RULE_COPY.flappingCooldownSentence,
    "cooldown",
    {},
    { setsSlotApart: false },
  );

  const currentCount: number | string =
    parseFlappingAlertCount(props.alertCountThreshold) ??
    (typeof props.alertCountThreshold === "string"
      ? props.alertCountThreshold
      : DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD);
  const currentWindow: number | string =
    parseFlappingMinutes(props.windowMinutes) ??
    (typeof props.windowMinutes === "string"
      ? props.windowMinutes
      : DEFAULT_FLAPPING_WINDOW_MINUTES);
  const currentCooldown: number | string =
    parseFlappingMinutes(props.cooldownMinutes) ??
    (typeof props.cooldownMinutes === "string"
      ? props.cooldownMinutes
      : DEFAULT_FLAPPING_COOLDOWN_MINUTES);

  const renderCountInput: () => ReactElement = (): ReactElement => {
    return (
      <Input
        id={countId}
        type={InputType.NUMBER}
        value={toInputText(props.alertCountThreshold)}
        ariaLabel={translate(GROUPING_RULE_COPY.flappingAlertCountLabel)}
        ariaInvalid={Boolean(error)}
        ariaDescribedby={error ? errorId : undefined}
        dataTestId={`${props.dataTestId}-count`}
        outerDivClassName="relative w-20 rounded-md shadow-sm"
        onChange={(text: string): void => {
          props.onChange({
            enabled: true,
            alertCountThreshold: parseFlappingAlertCount(text) ?? text,
            windowMinutes: currentWindow,
            cooldownMinutes: currentCooldown,
          });
        }}
        onBlur={props.onBlur}
      />
    );
  };

  const renderWindowInput: () => ReactElement = (): ReactElement => {
    return (
      <Input
        id={windowId}
        type={InputType.NUMBER}
        value={toInputText(props.windowMinutes)}
        ariaLabel={translate(GROUPING_RULE_COPY.flappingWindowLabel)}
        ariaInvalid={Boolean(error)}
        ariaDescribedby={error ? errorId : undefined}
        dataTestId={`${props.dataTestId}-window`}
        outerDivClassName="relative w-20 rounded-md shadow-sm"
        onChange={(text: string): void => {
          props.onChange({
            enabled: true,
            alertCountThreshold: currentCount,
            windowMinutes: parseFlappingMinutes(text) ?? text,
            cooldownMinutes: currentCooldown,
          });
        }}
        onBlur={props.onBlur}
      />
    );
  };

  const renderTriggerRow: () => ReactElement = (): ReactElement => {
    if (countIdx !== -1 && windowIdx !== -1) {
      const countFirst: boolean = countIdx < windowIdx;
      const firstIdx: number = countFirst ? countIdx : windowIdx;
      const firstLen: number = countFirst
        ? countMarker.length
        : windowMarker.length;
      const secondIdx: number = countFirst ? windowIdx : countIdx;
      const secondLen: number = countFirst
        ? windowMarker.length
        : countMarker.length;

      const beforeFirst: string = triggerSentence.slice(0, firstIdx).trim();
      const between: string = triggerSentence
        .slice(firstIdx + firstLen, secondIdx)
        .trim();
      const afterSecond: string = triggerSentence
        .slice(secondIdx + secondLen)
        .trim();

      return (
        <div
          className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1 pl-14 text-sm text-gray-700"
          data-testid={`${props.dataTestId}-trigger-row`}
        >
          {beforeFirst ? <span>{beforeFirst}</span> : <></>}
          {countFirst ? renderCountInput() : renderWindowInput()}
          {between ? <span>{between}</span> : <></>}
          {countFirst ? renderWindowInput() : renderCountInput()}
          {afterSecond ? <span>{afterSecond}</span> : <></>}
        </div>
      );
    }

    return (
      <div
        className="mt-3 flex flex-wrap items-center gap-x-2 gap-y-1 pl-14 text-sm text-gray-700"
        data-testid={`${props.dataTestId}-trigger-row`}
      >
        {renderCountInput()}
        {renderWindowInput()}
      </div>
    );
  };

  return (
    <div data-testid={props.dataTestId}>
      <Toggle
        title={translate(GROUPING_RULE_COPY.flappingDetectionTitle)}
        description={translate(GROUPING_RULE_COPY.flappingDetectionDescription)}
        value={props.enabled}
        dataTestId={`${props.dataTestId}-toggle`}
        onChange={(enabled: boolean): void => {
          props.onChange({
            enabled,
            alertCountThreshold:
              parseFlappingAlertCount(props.alertCountThreshold) ??
              DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD,
            windowMinutes:
              parseFlappingMinutes(props.windowMinutes) ??
              DEFAULT_FLAPPING_WINDOW_MINUTES,
            cooldownMinutes:
              parseFlappingMinutes(props.cooldownMinutes) ??
              DEFAULT_FLAPPING_COOLDOWN_MINUTES,
          });
        }}
        onBlur={(): void => {
          props.onBlur?.();
        }}
      />

      {props.enabled ? (
        <>
          {renderTriggerRow()}
          <div
            className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 pl-14 text-sm text-gray-700"
            data-testid={`${props.dataTestId}-cooldown-row`}
          >
            {cooldownAround.before ? (
              <span>{cooldownAround.before.trim()}</span>
            ) : (
              <></>
            )}
            <Input
              id={cooldownId}
              type={InputType.NUMBER}
              value={toInputText(props.cooldownMinutes)}
              ariaLabel={translate(GROUPING_RULE_COPY.flappingCooldownLabel)}
              ariaInvalid={Boolean(error)}
              ariaDescribedby={error ? errorId : undefined}
              dataTestId={`${props.dataTestId}-cooldown`}
              outerDivClassName="relative w-20 rounded-md shadow-sm"
              onChange={(text: string): void => {
                props.onChange({
                  enabled: true,
                  alertCountThreshold: currentCount,
                  windowMinutes: currentWindow,
                  cooldownMinutes: parseFlappingMinutes(text) ?? text,
                });
              }}
              onBlur={props.onBlur}
            />
            {cooldownAround.after ? (
              <span>{cooldownAround.after.trim()}</span>
            ) : (
              <></>
            )}
          </div>
        </>
      ) : (
        <></>
      )}

      {props.enabled && error ? (
        <FieldError
          id={errorId}
          message={error}
          className="mt-1 pl-14 text-sm"
          dataTestId={`${props.dataTestId}-error`}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default FlappingSettingField;
