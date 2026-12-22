import ApiKey from "Common/Models/DatabaseModels/ApiKey";
import OneUptimeDate from "Common/Types/Date";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Unified lifecycle badge and relative expiry cell for API Keys (#12003).
 *
 * Expired keys must never render as green "Enabled". Expiry takes precedence
 * over isEnabled (an expired key cannot authenticate even when enabled), and
 * an intentionally disabled key renders in the calm grey Paused tone
 * (Docs/ux/README.md#side-menus, DeliberateStatesNotDangerGuard).
 */

export const API_KEY_EXPIRING_SOON_DAYS: number = 14;

export enum ApiKeyLifecycleState {
  Expired = "expired",
  Paused = "paused",
  ExpiringSoon = "expiring_soon",
  Active = "active",
}

export const API_KEY_LIFECYCLE_LABELS: Readonly<
  Record<ApiKeyLifecycleState, string>
> = {
  [ApiKeyLifecycleState.Expired]: translationKey("Expired"),
  [ApiKeyLifecycleState.Paused]: translationKey("Paused"),
  [ApiKeyLifecycleState.ExpiringSoon]: translationKey("Expiring soon"),
  [ApiKeyLifecycleState.Active]: translationKey("Active"),
};

export const API_KEY_LIFECYCLE_TONES: Readonly<
  Record<ApiKeyLifecycleState, PillTone>
> = {
  [ApiKeyLifecycleState.Expired]: PillTone.Danger,
  [ApiKeyLifecycleState.Paused]: PillTone.Paused,
  [ApiKeyLifecycleState.ExpiringSoon]: PillTone.Warning,
  [ApiKeyLifecycleState.Active]: PillTone.Success,
};

export const getApiKeyLifecycleState: (
  apiKey: Pick<ApiKey, "isEnabled" | "expiresAt">,
  now?: Date | undefined,
) => ApiKeyLifecycleState = (
  apiKey: Pick<ApiKey, "isEnabled" | "expiresAt">,
  now: Date = OneUptimeDate.getCurrentDate(),
): ApiKeyLifecycleState => {
  const expiresAtMs: number | null = apiKey.expiresAt
    ? new Date(apiKey.expiresAt).getTime()
    : null;
  const nowMs: number = now.getTime();

  if (expiresAtMs !== null && Number.isFinite(expiresAtMs)) {
    if (expiresAtMs <= nowMs) {
      return ApiKeyLifecycleState.Expired;
    }
  }

  if (apiKey.isEnabled === false) {
    return ApiKeyLifecycleState.Paused;
  }

  if (expiresAtMs !== null && Number.isFinite(expiresAtMs)) {
    const msUntilExpiry: number = expiresAtMs - nowMs;
    const warningWindowMs: number =
      API_KEY_EXPIRING_SOON_DAYS * 24 * 60 * 60 * 1000;

    if (msUntilExpiry <= warningWindowMs) {
      return ApiKeyLifecycleState.ExpiringSoon;
    }
  }

  return ApiKeyLifecycleState.Active;
};

export interface ApiKeyLifecyclePillProps {
  apiKey: Pick<ApiKey, "isEnabled" | "expiresAt">;
  size?: PillSize | undefined;
  dataTestId?: string | undefined;
}

export const ApiKeyLifecyclePill: FunctionComponent<
  ApiKeyLifecyclePillProps
> = (props: ApiKeyLifecyclePillProps): ReactElement => {
  const state: ApiKeyLifecycleState = getApiKeyLifecycleState(props.apiKey);

  return (
    <Pill
      text={API_KEY_LIFECYCLE_LABELS[state]}
      tone={API_KEY_LIFECYCLE_TONES[state]}
      size={props.size}
      dataTestId={props.dataTestId || "api-key-lifecycle-pill"}
    />
  );
};

export interface ApiKeyExpiryCellProps {
  expiresAt?: Date | string | null | undefined;
  now?: Date | undefined;
}

export const ApiKeyExpiryCell: FunctionComponent<ApiKeyExpiryCellProps> = (
  props: ApiKeyExpiryCellProps,
): ReactElement => {
  if (!props.expiresAt) {
    return <TableEmptyValue />;
  }

  const expiryDate: Date = new Date(props.expiresAt);

  if (!Number.isFinite(expiryDate.getTime())) {
    return <TableEmptyValue />;
  }

  const now: Date = props.now || OneUptimeDate.getCurrentDate();
  const msUntilExpiry: number = expiryDate.getTime() - now.getTime();
  const isExpired: boolean = msUntilExpiry <= 0;
  const isExpiringSoon: boolean =
    !isExpired &&
    msUntilExpiry <= API_KEY_EXPIRING_SOON_DAYS * 24 * 60 * 60 * 1000;

  const formattedDate: string = OneUptimeDate.getDateAsFormattedString(
    expiryDate,
    { onlyShowDate: true },
  );
  const relativeText: string = OneUptimeDate.fromNow(expiryDate);

  const relativeClassName: string = isExpired
    ? "text-xs font-medium text-red-600"
    : isExpiringSoon
      ? "text-xs font-medium text-amber-700"
      : "text-xs text-gray-500";

  return (
    <div
      className="flex flex-col leading-tight"
      data-testid="api-key-expiry-cell"
      title={OneUptimeDate.getDateAsLocalFormattedString(expiryDate)}
    >
      <span className="text-sm text-gray-900">{formattedDate}</span>
      <span className={relativeClassName} data-testid="api-key-expiry-relative">
        {relativeText}
      </span>
    </div>
  );
};

export default ApiKeyLifecyclePill;
