import AdminModelAPI from "@oneuptime/admin-dashboard/Utils/ModelAPI";
import EnterpriseLicenseActivity from "Common/Models/DatabaseModels/EnterpriseLicenseActivity";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import EnterpriseLicenseReminderStage from "Common/Types/EnterpriseLicense/EnterpriseLicenseReminderStage";
import ObjectID from "Common/Types/ObjectID";
import { translationKey } from "Common/Types/Translator";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import FieldType from "Common/UI/Components/Types/FieldType";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * CUSTOMER ACTIVITY, ON A LICENSE'S PAGE IN THE ADMIN DASHBOARD (#13779).
 *
 * Every email the license's customer was sent - who to, and whether the
 * mail service took it - and what they did on the license page: the key
 * shown, copied or downloaded, an offline license token created. Newest
 * first. The license server writes it (LicenseActivity); nobody edits it.
 */

export const ACTIVITY_NAMES: Record<EnterpriseLicenseActivityType, string> = {
  [EnterpriseLicenseActivityType.LicenseEmail]: translationKey("License email"),
  [EnterpriseLicenseActivityType.RenewalEmail]: translationKey("Renewal email"),
  [EnterpriseLicenseActivityType.ExpiryReminder]:
    translationKey("Expiry reminder"),
  [EnterpriseLicenseActivityType.UserLimitEmail]:
    translationKey("User limit email"),
  [EnterpriseLicenseActivityType.PageLinkEmail]:
    translationKey("License page link"),
  [EnterpriseLicenseActivityType.LicenseKeyShown]:
    translationKey("License key viewed"),
  [EnterpriseLicenseActivityType.OfflineTokenIssued]: translationKey(
    "Offline license token created",
  ),
};

export const REMINDER_STAGE_NAMES: Record<
  EnterpriseLicenseReminderStage,
  string
> = {
  [EnterpriseLicenseReminderStage.FirstNotice]: translationKey("First reminder"),
  [EnterpriseLicenseReminderStage.TwoWeeks]: translationKey(
    "Two weeks before expiry",
  ),
  [EnterpriseLicenseReminderStage.OneWeek]: translationKey(
    "One week before expiry",
  ),
  [EnterpriseLicenseReminderStage.OneDay]: translationKey(
    "One day before expiry",
  ),
  [EnterpriseLicenseReminderStage.Expired]: translationKey("On expiry"),
  [EnterpriseLicenseReminderStage.GraceEnding]: translationKey(
    "Grace period ending",
  ),
  [EnterpriseLicenseReminderStage.GraceEnded]: translationKey(
    "Grace period ended",
  ),
};

interface DeliveryChip {
  text: string;
  tone: PillTone;
}

export const DELIVERY_CHIPS: Record<EnterpriseLicenseEmailDelivery, DeliveryChip> =
  {
    [EnterpriseLicenseEmailDelivery.Sending]: {
      text: translationKey("Sending"),
      tone: PillTone.Info,
    },
    [EnterpriseLicenseEmailDelivery.Sent]: {
      text: translationKey("Sent"),
      tone: PillTone.Success,
    },
    [EnterpriseLicenseEmailDelivery.PartlySent]: {
      text: translationKey("Partly sent"),
      tone: PillTone.Warning,
    },
    [EnterpriseLicenseEmailDelivery.Failed]: {
      text: translationKey("Failed"),
      tone: PillTone.Danger,
    },
    [EnterpriseLicenseEmailDelivery.NoRecipients]: {
      text: translationKey("No recipients"),
      tone: PillTone.Neutral,
    },
  };

// The people an activity names: whom an email went to, or who acted.
export const getActivityPeople: (
  activity: EnterpriseLicenseActivity,
) => Array<string> = (activity: EnterpriseLicenseActivity): Array<string> => {
  if (Array.isArray(activity.recipients) && activity.recipients.length > 0) {
    return activity.recipients.map((email: unknown): string => {
      return String(email);
    });
  }

  return activity.actorEmail ? [activity.actorEmail.toString()] : [];
};

export interface ComponentProps {
  licenseId: ObjectID;
  refreshToggle?: string | undefined;
}

const CustomerActivityTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  return (
    <ModelTable<EnterpriseLicenseActivity>
      modelType={EnterpriseLicenseActivity}
      modelAPI={AdminModelAPI}
      userPreferencesKey="admin-enterprise-license-activity-table"
      id="enterprise-license-activity-table"
      name="Enterprise License Customer Activity"
      isDeleteable={false}
      isEditable={false}
      isCreateable={false}
      isViewable={false}
      showRefreshButton={true}
      refreshToggle={props.refreshToggle}
      sortBy="createdAt"
      sortOrder={SortOrder.Descending}
      query={{
        enterpriseLicenseId: props.licenseId,
      }}
      cardProps={{
        title: t("pages.enterpriseLicenseView.activityCardTitle"),
        description: t("pages.enterpriseLicenseView.activityCardDescription"),
      }}
      noItemsMessage={t("pages.enterpriseLicenseView.noActivity")}
      filters={[]}
      columns={[
        {
          field: {
            activityType: true,
            reminderStage: true,
            instanceId: true,
          },
          title: "Activity",
          type: FieldType.Element,
          getElement: (item: EnterpriseLicenseActivity): ReactElement => {
            const name: string | undefined = item.activityType
              ? ACTIVITY_NAMES[item.activityType]
              : undefined;
            const stage: string | undefined = item.reminderStage
              ? REMINDER_STAGE_NAMES[item.reminderStage]
              : undefined;

            return (
              <div>
                <div className="text-sm text-gray-900">
                  {name ? translator.translateText(name) : item.activityType}
                </div>
                {stage ? (
                  <div className="text-xs text-gray-500">
                    {translator.translateText(stage)}
                  </div>
                ) : (
                  <></>
                )}
                {item.instanceId ? (
                  <div
                    dir="ltr"
                    className="font-mono text-xs text-gray-500 [overflow-wrap:anywhere]"
                  >
                    {item.instanceId}
                  </div>
                ) : (
                  <></>
                )}
              </div>
            );
          },
        },
        {
          field: {
            recipients: true,
            actorEmail: true,
          },
          title: "People",
          type: FieldType.Element,
          getElement: (item: EnterpriseLicenseActivity): ReactElement => {
            const people: Array<string> = getActivityPeople(item);

            if (people.length === 0) {
              return <TableEmptyValue isSmall={true} />;
            }

            return (
              <ul className="space-y-0.5">
                {people.map((email: string): ReactElement => {
                  return (
                    <li key={email} className="text-sm text-gray-700">
                      <bdi className="[overflow-wrap:anywhere]">{email}</bdi>
                    </li>
                  );
                })}
              </ul>
            );
          },
        },
        {
          field: {
            deliveryStatus: true,
          },
          title: "Delivery",
          type: FieldType.Element,
          getElement: (item: EnterpriseLicenseActivity): ReactElement => {
            const chip: DeliveryChip | undefined = item.deliveryStatus
              ? DELIVERY_CHIPS[item.deliveryStatus]
              : undefined;

            if (!chip) {
              return <TableEmptyValue isSmall={true} />;
            }

            return (
              <Pill text={chip.text} tone={chip.tone} size={PillSize.Small} />
            );
          },
        },
        {
          field: {
            createdAt: true,
          },
          title: "When",
          type: FieldType.DateTime,
        },
      ]}
    />
  );
};

export default CustomerActivityTable;
