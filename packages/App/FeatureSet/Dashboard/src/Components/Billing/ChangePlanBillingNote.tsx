import {
  CHANGE_PLAN_BILLING_NOTE_TEST_ID,
  ChangePlanBillingCopy,
  getRunningTrialEnd,
} from "./ChangePlanBilling";
import { MarketplacePurchaseEndedCopy } from "./MarketplacePurchaseEnded";
import OneUptimeDate from "Common/Types/Date";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * In the Change Plan picker, under the plans: whether the project is still
 * on a free trial the change keeps, and when it ends - or, when it is not,
 * that changing plan does not start one and what is billed straight away
 * (Components/Billing/ChangePlanBilling). A project that goes on by card
 * after its marketplace purchase has ended is told what its card is charged,
 * for the plan it was on as for any other.
 */

export interface ComponentProps {
  trialEndsAt: Date | string | null | undefined;
  // The project's marketplace purchase has ended, and it is paid by card now.
  isPaidByCardAgain?: boolean | undefined;
}

const ChangePlanBillingNote: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const runningTrialEnd: Date | null = getRunningTrialEnd(props.trialEndsAt);

  if (runningTrialEnd) {
    return (
      <Alert
        type={AlertType.INFO}
        className="mt-4"
        dataTestId={CHANGE_PLAN_BILLING_NOTE_TEST_ID}
        strongTitle={ChangePlanBillingCopy.trialTitle}
        title={
          <p>
            {translator.translateTemplate(
              ChangePlanBillingCopy.trialDescription,
              {
                date: OneUptimeDate.getDateAsLocalFormattedString(
                  runningTrialEnd,
                  true,
                ),
              },
            )}
          </p>
        }
      />
    );
  }

  return (
    <Alert
      type={AlertType.WARNING}
      className="mt-4"
      dataTestId={CHANGE_PLAN_BILLING_NOTE_TEST_ID}
      strongTitle={
        props.isPaidByCardAgain
          ? MarketplacePurchaseEndedCopy.billedToCardTitle
          : ChangePlanBillingCopy.noTrialTitle
      }
      title={
        <p>
          {translator.translateText(
            props.isPaidByCardAgain
              ? MarketplacePurchaseEndedCopy.billedToCardDescription
              : ChangePlanBillingCopy.noTrialDescription,
          )}
        </p>
      }
    />
  );
};

export default ChangePlanBillingNote;
