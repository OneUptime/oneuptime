import { formatReaderNumber } from "Common/Types/DateLanguage";
import AdminModelAPI from "@oneuptime/admin-dashboard/Utils/ModelAPI";
import EmptyFigure from "Common/UI/Components/EmptyFigure/EmptyFigure";
import PageMap from "@oneuptime/admin-dashboard/Utils/PageMap";
import RouteMap, { RouteUtil } from "@oneuptime/admin-dashboard/Utils/RouteMap";
import {
  CAN_BE_WHITE_LABELLED_DESCRIPTION,
  CAN_BE_WHITE_LABELLED_TITLE,
  LicenseStatusPill,
  SeatUsageMeter,
  WhiteLabelBadge,
  getLicenseLifecycle,
  getLicenseStatusText,
  getSeatUsageText,
  isOverUserLimit,
} from "../Components/LicenseUtil";
import { getLicenseItemName } from "../Components/LicenseBulkCopy";
import {
  CUSTOMER_EMAIL_DESCRIPTION,
  EMAIL_LICENSE_DESCRIPTION,
  EMAIL_LICENSE_TITLE,
  OTHER_CONTACTS_DESCRIPTION,
  OTHER_CONTACTS_PLACEHOLDER,
  OTHER_CONTACTS_TITLE,
} from "../Components/LicenseContactFields";
import useLicenseBulkActions, {
  LicenseBulkActionsResult,
} from "../Components/useLicenseBulkActions";
import Route from "Common/Types/API/Route";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import EnterpriseLicenseUsageUtil from "Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { ModalTableBulkDefaultActions } from "Common/UI/Components/ModelTable/BaseModelTable";
import Page from "Common/UI/Components/Page/Page";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

interface LicenseStats {
  total: number;
  active: number;
  expiringSoon: number;
  expired: number;
  overLimit: number;
}

interface StatTileProps {
  label: string;
  value: number | null;
  icon: IconProp;
  iconClassName: string;
}

const StatTile: FunctionComponent<StatTileProps> = (
  props: StatTileProps,
): ReactElement => {
  return (
    <div className="flex items-center gap-4 rounded-lg bg-white p-5 shadow ring-1 ring-black ring-opacity-5">
      <div
        className={`flex h-10 w-10 flex-shrink-0 items-center justify-center rounded-lg ${props.iconClassName}`}
      >
        <Icon icon={props.icon} className="h-5 w-5" />
      </div>
      <div>
        <div className="text-sm text-gray-500">{props.label}</div>
        <div className="text-2xl font-semibold text-gray-900">
          {props.value === null ? (
            <EmptyFigure />
          ) : (
            formatReaderNumber(props.value)
          )}
        </div>
      </div>
    </div>
  );
};

const EnterpriseLicenses: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const { t } = useTranslation();

  const [stats, setStats] = useState<LicenseStats | null>(null);
  const [reminderDays, setReminderDays] = useState<number>(
    EnterpriseLicenseUsageUtil.defaultExpiryReminderDays,
  );
  const [statsError, setStatsError] = useState<string>("");
  const [tableRefreshToggle, setTableRefreshToggle] = useState<boolean>(false);

  // Change Expiry Date, and the dialog it asks for the date in.
  const {
    bulkActions: licenseBulkActions,
    modals: licenseBulkModals,
  }: LicenseBulkActionsResult = useLicenseBulkActions();

  /*
   * Rendered only on OneUptime Cloud: the core shell at
   * Pages/EnterpriseLicenses/Index.tsx shows its own empty state everywhere
   * billing is disabled.
   */
  useEffect(() => {
    const loadStats: () => Promise<void> = async (): Promise<void> => {
      try {
        const globalConfig: GlobalConfig | null =
          await AdminModelAPI.getItem<GlobalConfig>({
            modelType: GlobalConfig,
            id: ObjectID.getZeroObjectID(),
            select: {
              enterpriseLicenseExpiryReminderDays: true,
            },
          });

        const configuredReminderDays: number =
          globalConfig?.enterpriseLicenseExpiryReminderDays ||
          EnterpriseLicenseUsageUtil.defaultExpiryReminderDays;

        setReminderDays(configuredReminderDays);

        const licenses: ListResult<EnterpriseLicense> =
          await AdminModelAPI.getList<EnterpriseLicense>({
            modelType: EnterpriseLicense,
            query: {},
            limit: LIMIT_MAX,
            skip: 0,
            select: {
              expiresAt: true,
              userLimit: true,
              currentUserCount: true,
            },
            sort: {},
          });

        const nextStats: LicenseStats = {
          total: licenses.count,
          active: 0,
          expiringSoon: 0,
          expired: 0,
          overLimit: 0,
        };

        for (const license of licenses.data) {
          const lifecycle: ReturnType<typeof getLicenseLifecycle> =
            getLicenseLifecycle(license.expiresAt, configuredReminderDays);

          if (lifecycle?.state === "expired") {
            nextStats.expired += 1;
          } else if (lifecycle?.state === "expiring-soon") {
            nextStats.expiringSoon += 1;
          } else {
            nextStats.active += 1;
          }

          if (isOverUserLimit(license.userLimit, license.currentUserCount)) {
            nextStats.overLimit += 1;
          }
        }

        setStats(nextStats);
        setStatsError("");
      } catch (err) {
        setStatsError(API.getFriendlyMessage(err));
      }
    };

    loadStats().catch((err: Error) => {
      setStatsError(API.getFriendlyMessage(err));
    });
  }, [tableRefreshToggle]);

  return (
    <Page
      title={t("pages.enterpriseLicenses.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.enterpriseLicenses"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.ENTERPRISE_LICENSES] as Route,
          ),
        },
      ]}
    >
      <div>
        {statsError ? (
          <div className="mb-6">
            <ErrorMessage message={statsError} />
          </div>
        ) : (
          <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-5">
            <StatTile
              label="Total licenses"
              value={stats ? stats.total : null}
              icon={IconProp.Lock}
              iconClassName="bg-slate-100 text-slate-600"
            />
            <StatTile
              label="Active"
              value={stats ? stats.active : null}
              icon={IconProp.CheckCircle}
              iconClassName="bg-green-50 text-green-600"
            />
            <StatTile
              label="Expiring soon"
              value={stats ? stats.expiringSoon : null}
              icon={IconProp.Clock}
              iconClassName="bg-amber-50 text-amber-600"
            />
            <StatTile
              label="Expired"
              value={stats ? stats.expired : null}
              icon={IconProp.Error}
              iconClassName="bg-red-50 text-red-600"
            />
            <StatTile
              label="Over user limit"
              value={stats ? stats.overLimit : null}
              icon={IconProp.Alert}
              iconClassName="bg-red-50 text-red-600"
            />
          </div>
        )}

        <ModelTable<EnterpriseLicense>
          modelType={EnterpriseLicense}
          modelAPI={AdminModelAPI}
          userPreferencesKey="admin-enterprise-licenses-table"
          id="enterprise-licenses-table"
          name="Enterprise Licenses"
          /*
           * Delete in each row's ⋯ and in Bulk Actions, as on the license's
           * own page: cleaning up expired licenses and the duplicates a
           * second issue leaves. What deleting one does to the customer's
           * installations is said in every Delete dialog
           * (DeleteConsequences, EnterpriseLicense).
           */
          isDeleteable={true}
          /*
           * By company and masked key: one company can hold two licenses,
           * and "Delete Netlock.hu?" would not say which.
           */
          getItemName={(item: EnterpriseLicense): string => {
            return getLicenseItemName({
              companyName: item.companyName,
              licenseKey: item.licenseKey,
            });
          }}
          bulkActions={{
            buttons: [
              ...licenseBulkActions,
              ModalTableBulkDefaultActions.Delete,
            ],
          }}
          isEditable={false}
          isCreateable={true}
          isViewable={true}
          showViewIdButton={true}
          showRefreshButton={true}
          onFetchSuccess={() => {
            // Keep the stat tiles in sync with table refreshes.
            setTableRefreshToggle((value: boolean) => {
              return !value;
            });
          }}
          cardProps={{
            title: t("pages.enterpriseLicenses.cardTitle"),
            description: t("pages.enterpriseLicenses.cardDescription"),
          }}
          noItemsMessage={t("pages.enterpriseLicenses.noItems")}
          searchableFields={["companyName", "email"]}
          viewPageRoute={Navigation.getCurrentRoute()}
          /*
           * No key is made in the browser: a license created with the key
           * left blank gets one from the server's CSPRNG
           * (EnterpriseLicenseService.onBeforeCreate).
           */
          formSteps={[
            { title: "Customer", id: "customer" },
            { title: "License", id: "license" },
          ]}
          formFields={[
            {
              field: {
                companyName: true,
              },
              title: "Company Name",
              stepId: "customer",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              placeholder: "Acme, Inc.",
            },
            {
              field: {
                email: true,
              },
              title: "Email",
              stepId: "customer",
              description: CUSTOMER_EMAIL_DESCRIPTION,
              fieldType: FormFieldSchemaType.Email,
              required: false,
              placeholder: "buyer@acme.com",
            },
            {
              field: {
                otherContactEmails: true,
              },
              title: OTHER_CONTACTS_TITLE,
              stepId: "customer",
              description: OTHER_CONTACTS_DESCRIPTION,
              fieldType: FormFieldSchemaType.LongText,
              required: false,
              placeholder: OTHER_CONTACTS_PLACEHOLDER,
              disableSpellCheck: true,
            },
            /*
             * On by default: a customer hears about their license from
             * OneUptime the moment it exists (#13779). Off, for a license
             * someone hands over themselves; Send License Email on the
             * license's page sends it later.
             */
            {
              field: {
                isLicenseEmailPending: true,
              },
              title: EMAIL_LICENSE_TITLE,
              stepId: "customer",
              description: EMAIL_LICENSE_DESCRIPTION,
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
              defaultValue: true,
            },
            {
              field: {
                annualContractValue: true,
              },
              title: "Annual Contract Value (USD)",
              stepId: "customer",
              fieldType: FormFieldSchemaType.PositiveNumber,
              required: false,
              placeholder: "0",
            },
            {
              field: {
                licenseKey: true,
              },
              title: "License Key",
              stepId: "license",
              description: "Leave blank to auto-generate a key.",
              fieldType: FormFieldSchemaType.Text,
              required: false,
              placeholder: "Auto-generated if left blank",
              disableSpellCheck: true,
            },
            {
              field: {
                expiresAt: true,
              },
              title: "Expires At",
              stepId: "license",
              fieldType: FormFieldSchemaType.Date,
              required: true,
            },
            {
              field: {
                isEvaluationLicense: true,
              },
              title: "Evaluation License",
              stepId: "license",
              description:
                "Turn on for an evaluation/testing key. The customer's installation shows an evaluation notice and it is not meant for production use.",
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
            },
            {
              field: {
                userLimit: true,
              },
              title: "User Limit",
              stepId: "license",
              description:
                "Maximum number of users allowed under this license. Leave blank for no limit.",
              fieldType: FormFieldSchemaType.PositiveNumber,
              required: false,
              placeholder: "No limit",
            },
            {
              field: {
                canBeWhiteLabelled: true,
              },
              title: CAN_BE_WHITE_LABELLED_TITLE,
              stepId: "license",
              description: CAN_BE_WHITE_LABELLED_DESCRIPTION,
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
            },
          ]}
          selectMoreFields={{
            userLimit: true,
            currentUserCount: true,
            canBeWhiteLabelled: true,
          }}
          filters={[
            {
              field: {
                companyName: true,
              },
              title: "Company Name",
              type: FieldType.Text,
            },
            {
              field: {
                email: true,
              },
              title: "Email",
              type: FieldType.Email,
            },
            {
              field: {
                expiresAt: true,
              },
              title: "Expires At",
              type: FieldType.Date,
            },
            {
              field: {
                userLimit: true,
              },
              title: "User Limit",
              type: FieldType.Number,
            },
            {
              field: {
                currentUserCount: true,
              },
              title: "Current Users",
              type: FieldType.Number,
            },
          ]}
          columns={[
            {
              field: {
                companyName: true,
              },
              title: "Company",
              type: FieldType.Text,
            },
            {
              field: {
                email: true,
              },
              title: "Email",
              type: FieldType.Email,
            },
            /*
             * Export CSV (in Bulk Actions) writes these columns as the list
             * shows them: the key masked, as everywhere a list or an email
             * shows one, never the whole key an installation activates
             * with; the type, status and seats in words, not the raw
             * columns under them.
             */
            {
              field: {
                licenseKey: true,
              },
              title: "License Key",
              type: FieldType.Element,
              getElement: (item: EnterpriseLicense): ReactElement => {
                return (
                  <span className="font-mono text-xs text-gray-600">
                    {EnterpriseLicenseUsageUtil.maskLicenseKey(
                      item.licenseKey || "",
                    )}
                  </span>
                );
              },
              getExportValue: (item: EnterpriseLicense): string => {
                return item.licenseKey
                  ? EnterpriseLicenseUsageUtil.maskLicenseKey(item.licenseKey)
                  : "";
              },
            },
            {
              field: {
                isEvaluationLicense: true,
              },
              title: "Type",
              type: FieldType.Element,
              getExportValue: (item: EnterpriseLicense): string => {
                return [
                  item.isEvaluationLicense ? "Evaluation" : "Production",
                  item.canBeWhiteLabelled ? "White-label" : "",
                ]
                  .filter((part: string): boolean => {
                    return part.length > 0;
                  })
                  .join(", ");
              },
              getElement: (item: EnterpriseLicense): ReactElement => {
                return (
                  <span className="inline-flex flex-wrap items-center gap-1">
                    {item.isEvaluationLicense ? (
                      <Pill
                        text="Evaluation"
                        tone={PillTone.Info}
                        isDotHidden={true}
                      />
                    ) : (
                      <Pill
                        text="Production"
                        tone={PillTone.Neutral}
                        isDotHidden={true}
                      />
                    )}
                    {item.canBeWhiteLabelled ? <WhiteLabelBadge /> : <></>}
                  </span>
                );
              },
            },
            {
              field: {
                expiresAt: true,
              },
              title: "Status",
              type: FieldType.Element,
              getExportValue: (item: EnterpriseLicense): string => {
                return getLicenseStatusText(
                  getLicenseLifecycle(item.expiresAt, reminderDays),
                );
              },
              getElement: (item: EnterpriseLicense): ReactElement => {
                return (
                  <LicenseStatusPill
                    expiresAt={item.expiresAt}
                    reminderDays={reminderDays}
                  />
                );
              },
            },
            {
              field: {
                currentUserCount: true,
              },
              title: "Seats",
              type: FieldType.Element,
              getExportValue: (item: EnterpriseLicense): string => {
                return getSeatUsageText({
                  currentUserCount: item.currentUserCount,
                  userLimit: item.userLimit,
                });
              },
              getElement: (item: EnterpriseLicense): ReactElement => {
                return (
                  <SeatUsageMeter
                    currentUserCount={item.currentUserCount}
                    userLimit={item.userLimit}
                  />
                );
              },
            },
            {
              field: {
                expiresAt: true,
              },
              title: "Expires At",
              type: FieldType.Date,
              hideOnMobile: true,
            },
            {
              field: {
                userCountUpdatedAt: true,
              },
              title: "Last Report",
              type: FieldType.DateTime,
              hideOnMobile: true,
              noValueMessage: "Never",
            },
          ]}
        />

        {licenseBulkModals}

        <div className="mt-6">
          <CardModelDetail<GlobalConfig>
            name="License Notification Settings"
            modelAPI={AdminModelAPI}
            cardProps={{
              title: t("pages.enterpriseLicenses.settingsCardTitle"),
              description: t(
                "pages.enterpriseLicenses.settingsCardDescription",
              ),
            }}
            isEditable={true}
            editButtonText={t("pages.enterpriseLicenses.settingsEditButton")}
            formFields={[
              {
                field: {
                  enterpriseLicenseNotificationEmail: true,
                },
                title: "OneUptime Enterprise License Email",
                description:
                  "OneUptime email address that gets a copy of every expiry reminder and user limit email sent to customers.",
                fieldType: FormFieldSchemaType.Email,
                required: false,
                placeholder: "enterprise@oneuptime.com",
              },
              {
                field: {
                  enterpriseLicenseExpiryReminderDays: true,
                },
                title: "Expiry Reminder (Days)",
                description:
                  "How many days before a license expires that its customer gets the first reminder. More follow, up to the end of its grace period.",
                fieldType: FormFieldSchemaType.PositiveNumber,
                required: false,
                placeholder: `${EnterpriseLicenseUsageUtil.defaultExpiryReminderDays}`,
              },
            ]}
            /*
             * The expiry reminder decides which licenses are expiring soon -
             * the tiles above and each row's status - so they are counted
             * again with the one just saved, not kept on the old one until
             * a reload (issue #6766).
             */
            onSaveSuccess={() => {
              setTableRefreshToggle((value: boolean) => {
                return !value;
              });
            }}
            modelDetailProps={{
              modelType: GlobalConfig,
              id: "model-detail-license-notification-settings",
              fields: [
                {
                  field: {
                    enterpriseLicenseNotificationEmail: true,
                  },
                  title: "OneUptime Enterprise License Email",
                  fieldType: FieldType.Email,
                  placeholder: "Not configured — customers are still emailed",
                },
                {
                  field: {
                    enterpriseLicenseExpiryReminderDays: true,
                  },
                  title: "Expiry Reminder (Days)",
                  fieldType: FieldType.Number,
                  // A sentence built around the default: in the reader's words already.
                  isPlaceholderTranslated: true,
                  placeholder: translator.translateTemplate(
                    "{{value}} (default)",
                    {
                      value: translator.formatNumber(
                        EnterpriseLicenseUsageUtil.defaultExpiryReminderDays,
                      ),
                    },
                  ),
                },
              ],
              modelId: ObjectID.getZeroObjectID(),
            }}
          />
        </div>
      </div>
    </Page>
  );
};

export default EnterpriseLicenses;
