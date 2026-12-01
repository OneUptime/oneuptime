import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import { translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import { ModelSwitchConfirmation } from "Common/UI/Components/ModelSwitch/ModelSwitchRow";
import { BILLING_ENABLED } from "Common/UI/Config";
import React, { FunctionComponent, ReactElement } from "react";

export const UNVERIFIED_ADMIN_PHONE_POLICY_SWITCH_TEST_ID: string =
  "allow-unverified-admin-phone-notifications";

export const UNVERIFIED_ADMIN_PHONE_POLICY_COPY: {
  cardTitle: string;
  cardDescription: string;
  switchTitle: string;
  switchOnDescription: string;
  switchOffDescription: string;
  confirmTitle: string;
  confirmDescription: string;
  confirmWarning: string;
  confirmSubmitButton: string;
} = {
  cardTitle: translationKey("Admin-Added Phone Verification"),
  cardDescription: translationKey(
    "Choose whether on-call SMS and phone calls can reach administrator-entered numbers before the user verifies them.",
  ),
  switchTitle: translationKey(
    "Allow paging admin-added phone numbers before verification",
  ),
  switchOnDescription: translationKey(
    "SMS and Call numbers added by an admin can receive on-call notifications immediately while visibly labeled unverified.",
  ),
  switchOffDescription: translationKey(
    "Every SMS and Call number must be verified by its user before receiving on-call notifications.",
  ),
  confirmTitle: translationKey(
    "Allow paging unverified admin-added phone numbers?",
  ),
  confirmDescription: translationKey(
    "SMS and Call numbers entered by administrators will be allowed to receive on-call notifications immediately, even while unverified. Users are always emailed when an admin adds or changes their number, and unverified numbers stay clearly labeled.",
  ),
  confirmWarning: translationKey(
    "Mistyped phone numbers may receive on-call alerts until the user verifies or removes them.",
  ),
  confirmSubmitButton: translationKey("Allow unverified admin phones"),
};

export interface ComponentProps {
  isBillingEnabled?: boolean | undefined;
  onChange?: ((isOn: boolean) => void) | undefined;
}

const UnverifiedAdminPhonePolicyCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isBillingEnabled: boolean =
    props.isBillingEnabled === undefined
      ? BILLING_ENABLED
      : props.isBillingEnabled;

  if (isBillingEnabled) {
    return <></>;
  }

  return (
    <ModelSwitchCard<GlobalConfig>
      modelType={GlobalConfig}
      modelId={ObjectID.getZeroObjectID()}
      column="allowUnverifiedAdminPhoneNotifications"
      cardTitle={UNVERIFIED_ADMIN_PHONE_POLICY_COPY.cardTitle}
      cardDescription={UNVERIFIED_ADMIN_PHONE_POLICY_COPY.cardDescription}
      title={UNVERIFIED_ADMIN_PHONE_POLICY_COPY.switchTitle}
      getDescription={(isOn: boolean): string => {
        return isOn
          ? UNVERIFIED_ADMIN_PHONE_POLICY_COPY.switchOnDescription
          : UNVERIFIED_ADMIN_PHONE_POLICY_COPY.switchOffDescription;
      }}
      getConfirmation={(
        isTurningOn: boolean,
      ): ModelSwitchConfirmation | undefined => {
        if (!isTurningOn) {
          return undefined;
        }

        return {
          title: UNVERIFIED_ADMIN_PHONE_POLICY_COPY.confirmTitle,
          description: UNVERIFIED_ADMIN_PHONE_POLICY_COPY.confirmDescription,
          warning: UNVERIFIED_ADMIN_PHONE_POLICY_COPY.confirmWarning,
          submitButtonText:
            UNVERIFIED_ADMIN_PHONE_POLICY_COPY.confirmSubmitButton,
          submitButtonType: ButtonStyleType.PRIMARY,
        };
      }}
      onChange={props.onChange}
      dataTestId={UNVERIFIED_ADMIN_PHONE_POLICY_SWITCH_TEST_ID}
    />
  );
};

export default UnverifiedAdminPhonePolicyCard;
