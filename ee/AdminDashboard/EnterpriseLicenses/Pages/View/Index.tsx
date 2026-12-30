import AdminModelAPI from "@oneuptime/admin-dashboard/Utils/ModelAPI";
import EmptyFigure from "Common/UI/Components/EmptyFigure/EmptyFigure";
import PageMap from "@oneuptime/admin-dashboard/Utils/PageMap";
import RouteMap, { RouteUtil } from "@oneuptime/admin-dashboard/Utils/RouteMap";
import {
  CAN_BE_WHITE_LABELLED_DESCRIPTION,
  CAN_BE_WHITE_LABELLED_TITLE,
  EnterpriseLicenseInstanceStatusPill,
  LicenseStatusPill,
  SeatUsageMeter,
} from "../../Components/LicenseUtil";
import {
  EnterpriseLicenseUsageRefreshIntervalInMilliseconds,
  getEnterpriseLicenseUsageBoundaryRefreshDelay,
  isEnterpriseLicenseUsageRequestCurrent,
} from "../../Components/LicenseActivityUtil";
import OfflineLicenseTokenCard from "../../Components/OfflineLicenseTokenCard";
import CustomerAccessCard from "../../Components/CustomerAccessCard";
import CustomerActivityTable from "../../Components/CustomerActivityTable";
import {
  OTHER_CONTACTS_DESCRIPTION,
  OTHER_CONTACTS_PLACEHOLDER,
  OTHER_CONTACTS_TITLE,
  CUSTOMER_EMAIL_DESCRIPTION,
} from "../../Components/LicenseContactFields";
import { getLicenseItemName } from "../../Components/LicenseBulkCopy";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import EnterpriseLicenseUsageSnapshot from "Common/Types/EnterpriseLicense/EnterpriseLicenseUsageSnapshot";
import EnterpriseLicenseUsageUtil from "Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage";
import VersionUtil from "Common/Utils/VersionUtil";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon from "Common/UI/Components/Icon/Icon";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import ModelPage from "Common/UI/Components/Page/ModelPage";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import { APP_API_URL } from "Common/UI/Config";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

// A release's version, as OneUptime writes it everywhere: v14.2.0.
const VERSION_PREFIX: string = "v";

const fetchEnterpriseLicenseUsageSnapshot: (
  modelId: string,
) => Promise<EnterpriseLicenseUsageSnapshot> = async (
  modelId: string,
): Promise<EnterpriseLicenseUsageSnapshot> => {
  const usageResponse: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        `/enterprise-license/${modelId}/active-usage`,
      ),
    });

  if (usageResponse instanceof HTTPErrorResponse) {
    throw usageResponse;
  }

  return usageResponse.data as unknown as EnterpriseLicenseUsageSnapshot;
};

interface TimedEnterpriseLicenseUsageSnapshot {
  snapshot: EnterpriseLicenseUsageSnapshot;
  requestStartedAt: number;
}

const EnterpriseLicenseView: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const { t } = useTranslation();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const modelIdString: string = modelId.toString();

  const [license, setLicense] = useState<EnterpriseLicense | null>(null);
  /*
   * Bumped when the license card saves, so the license is read again: the
   * seat meter ("of 50 licensed"), the expiry badge, the offline token card
   * and the Delete card read the company, user limit and expiry from it, and
   * kept the values from before the edit until a reload (issue #6766).
   */
  const [licenseSaveCount, setLicenseSaveCount] = useState<number>(0);
  // Bumped after a customer access action, so the activity is read again.
  const [activityRefreshCount, setActivityRefreshCount] = useState<number>(0);
  const [timedUsageSnapshot, setTimedUsageSnapshot] =
    useState<TimedEnterpriseLicenseUsageSnapshot | null>(null);
  const usageSnapshot: EnterpriseLicenseUsageSnapshot | null =
    timedUsageSnapshot?.snapshot || null;
  const [instanceTableRefreshCounter, setInstanceTableRefreshCounter] =
    useState<number>(0);
  const usageSnapshotRequestIdRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const [masterAdminEmails, setMasterAdminEmails] = useState<Array<string>>([]);
  const [reminderDays, setReminderDays] = useState<number>(
    EnterpriseLicenseUsageUtil.defaultExpiryReminderDays,
  );
  const [usageError, setUsageError] = useState<string>("");
  /*
   * The latest OneUptime release as known to this (hosted) installation. Used
   * to badge customer instances that are running an older build.
   */
  const [latestReleaseVersion, setLatestReleaseVersion] = useState<string>("");

  const refreshUsageSnapshot: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestId: number = ++usageSnapshotRequestIdRef.current;
      const requestStartedAt: number = performance.now();

      try {
        const snapshot: EnterpriseLicenseUsageSnapshot =
          await fetchEnterpriseLicenseUsageSnapshot(modelIdString);

        /* A slower, older request must never replace a newer snapshot. */
        if (
          !isEnterpriseLicenseUsageRequestCurrent(
            requestId,
            usageSnapshotRequestIdRef.current,
          )
        ) {
          return;
        }

        setTimedUsageSnapshot({
          snapshot,
          requestStartedAt,
        });
        setMasterAdminEmails([...snapshot.masterAdminEmails].sort());
        setUsageError("");
      } catch (err) {
        /* A stale failure must not cover a newer successful snapshot. */
        if (
          isEnterpriseLicenseUsageRequestCurrent(
            requestId,
            usageSnapshotRequestIdRef.current,
          )
        ) {
          setUsageError(API.getFriendlyMessage(err));
        }
      }
    }, [modelIdString]);

  useEffect(() => {
    const loadUsage: () => Promise<void> = async (): Promise<void> => {
      try {
        const fetchedLicense: EnterpriseLicense | null =
          await AdminModelAPI.getItem<EnterpriseLicense>({
            modelType: EnterpriseLicense,
            id: new ObjectID(modelIdString),
            select: {
              companyName: true,
              expiresAt: true,
              userLimit: true,
              // The Delete card names the license by its masked key too.
              licenseKey: true,
              // Customer Access: who is told, and whether they have been.
              email: true,
              otherContactEmails: true,
              isLicenseEmailPending: true,
            },
          });

        const globalConfig: GlobalConfig | null =
          await AdminModelAPI.getItem<GlobalConfig>({
            modelType: GlobalConfig,
            id: ObjectID.getZeroObjectID(),
            select: {
              enterpriseLicenseExpiryReminderDays: true,
              latestReleaseVersion: true,
            },
          });

        setReminderDays(
          globalConfig?.enterpriseLicenseExpiryReminderDays ||
            EnterpriseLicenseUsageUtil.defaultExpiryReminderDays,
        );

        setLatestReleaseVersion(globalConfig?.latestReleaseVersion || "");

        await refreshUsageSnapshot();
        setLicense(fetchedLicense);
      } catch (err) {
        setUsageError(API.getFriendlyMessage(err));
      }
    };

    loadUsage().catch((err: Error) => {
      setUsageError(API.getFriendlyMessage(err));
    });
  }, [modelIdString, refreshUsageSnapshot, licenseSaveCount]);

  /*
   * Reports can arrive while this page stays open. Polling keeps the headline
   * and row statuses current, while the boundary timer flips the next active
   * instance at the exact seven-day mark instead of waiting for a poll.
   */
  useEffect(() => {
    const refreshInstanceTable: () => void = (): void => {
      setInstanceTableRefreshCounter((counter: number): number => {
        return counter + 1;
      });
    };
    const refreshUsageAndInstanceTable: () => void = (): void => {
      /* Start both requests together; table latency must not delay the badge. */
      refreshInstanceTable();
      refreshUsageSnapshot().catch((err: Error) => {
        setUsageError(API.getFriendlyMessage(err));
      });
    };
    const interval: ReturnType<typeof setInterval> = setInterval(
      refreshUsageAndInstanceTable,
      EnterpriseLicenseUsageRefreshIntervalInMilliseconds,
    );
    const elapsedSinceRequestStarted: number = timedUsageSnapshot
      ? performance.now() - timedUsageSnapshot.requestStartedAt
      : 0;
    const boundaryDelay: number | null = timedUsageSnapshot
      ? getEnterpriseLicenseUsageBoundaryRefreshDelay(
          timedUsageSnapshot.snapshot,
          elapsedSinceRequestStarted,
        )
      : null;
    const boundaryTimer: ReturnType<typeof setTimeout> | undefined =
      boundaryDelay !== null
        ? setTimeout(refreshUsageAndInstanceTable, boundaryDelay)
        : undefined;

    return () => {
      clearInterval(interval);

      if (boundaryTimer !== undefined) {
        clearTimeout(boundaryTimer);
      }
    };
  }, [refreshUsageSnapshot, timedUsageSnapshot]);

  return (
    <ModelPage
      modelId={modelId}
      modelNameField="companyName"
      modelType={EnterpriseLicense}
      modelAPI={AdminModelAPI}
      title={t("pages.enterpriseLicenseView.title")}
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
        {
          title: t("breadcrumbs.enterpriseLicense"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.ENTERPRISE_LICENSE_VIEW] as Route,
            {
              modelId,
            },
          ),
        },
      ]}
    >
      <div className="space-y-6">
        <CardModelDetail<EnterpriseLicense>
          name="Enterprise License"
          modelAPI={AdminModelAPI}
          cardProps={{
            title: t("pages.enterpriseLicenseView.cardTitle"),
            description: t("pages.enterpriseLicenseView.cardDescription"),
          }}
          isEditable={true}
          editButtonText={t("pages.enterpriseLicenseView.editButton")}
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
            {
              field: {
                annualContractValue: true,
              },
              title: "Annual Contract Value (USD)",
              stepId: "customer",
              fieldType: FormFieldSchemaType.PositiveNumber,
              required: false,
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
          onSaveSuccess={() => {
            setLicenseSaveCount((count: number): number => {
              return count + 1;
            });
          }}
          modelDetailProps={{
            modelType: EnterpriseLicense,
            id: "model-detail-enterprise-license",
            fields: [
              {
                field: {
                  _id: true,
                },
                title: "License ID",
                fieldType: FieldType.ObjectID,
              },
              {
                field: {
                  companyName: true,
                },
                title: "Company Name",
                fieldType: FieldType.Text,
              },
              {
                field: {
                  licenseKey: true,
                },
                title: "License Key",
                description:
                  "The key the customer enters in their self-hosted installation.",
                fieldType: FieldType.HiddenText,
                opts: {
                  isCopyable: true,
                },
              },
              {
                field: {
                  expiresAt: true,
                },
                title: "Expires At",
                fieldType: FieldType.Date,
              },
              {
                field: {
                  isEvaluationLicense: true,
                },
                title: "Evaluation License",
                description:
                  "When on, the customer's installation shows an evaluation notice and the key is not meant for production use.",
                fieldType: FieldType.Boolean,
              },
              {
                field: {
                  userLimit: true,
                },
                title: "User Limit",
                fieldType: FieldType.Number,
                placeholder: "No limit",
              },
              {
                field: {
                  canBeWhiteLabelled: true,
                },
                title: CAN_BE_WHITE_LABELLED_TITLE,
                description:
                  "When on, the customer can replace the OneUptime name and logo on their installation.",
                fieldType: FieldType.Boolean,
              },
              {
                field: {
                  annualContractValue: true,
                },
                title: "Annual Contract Value (USD)",
                fieldType: FieldType.Number,
              },
              {
                field: {
                  createdAt: true,
                },
                title: "Issued On",
                fieldType: FieldType.Date,
              },
            ],
            modelId: modelId,
          }}
        />

        <CustomerAccessCard
          licenseId={modelId}
          license={license}
          onChanged={() => {
            setLicenseSaveCount((count: number): number => {
              return count + 1;
            });
            setActivityRefreshCount((count: number): number => {
              return count + 1;
            });
          }}
        />

        <OfflineLicenseTokenCard
          licenseId={modelId}
          companyName={license?.companyName}
        />

        <Card
          title={t("pages.enterpriseLicenseView.usageCardTitle")}
          description={t("pages.enterpriseLicenseView.usageCardDescription")}
        >
          {usageError ? (
            <ErrorMessage message={usageError} />
          ) : (
            <div className="mt-2 grid grid-cols-1 gap-6 md:grid-cols-2">
              <div>
                <div className="text-sm text-gray-500">
                  {translator.translateText("Seats in use")}
                </div>
                <div className="mt-1 text-4xl font-semibold text-gray-900">
                  {license ? (
                    translator.formatNumber(
                      usageSnapshot?.currentUserCount || 0,
                    )
                  ) : (
                    <EmptyFigure />
                  )}
                  {license?.userLimit ? (
                    <span className="ml-2 text-lg font-normal text-gray-500">
                      {translator.translatePlural(
                        {
                          one: "of {{count}} licensed",
                          other: "of {{count}} licensed",
                        },
                        license.userLimit,
                      )}
                    </span>
                  ) : (
                    <span className="ml-2 text-lg font-normal text-gray-500">
                      {formatInline(
                        [
                          "",
                          translator.translateText("no seat limit") as string,
                        ],
                        translator,
                      )}
                    </span>
                  )}
                </div>
                <div className="mt-3">
                  <SeatUsageMeter
                    currentUserCount={
                      usageSnapshot?.currentUserCount ?? undefined
                    }
                    userLimit={license?.userLimit}
                  />
                </div>
                <div className="mt-3 text-sm text-gray-500">
                  {usageSnapshot?.lastUsageReportedAt
                    ? translator.translateTemplate(
                        "Last reported {{time}}",
                        {
                          time: OneUptimeDate.getDateAsUserFriendlyFormattedString(
                            new Date(usageSnapshot.lastUsageReportedAt),
                          ),
                        },
                        { setsValuesApart: true },
                      )
                    : translator.translateText(
                        "This license has not reported usage yet.",
                      )}
                </div>
                <div className="mt-1 text-xs text-gray-500">
                  {translator.translatePlural(
                    {
                      one: "Only instances active within the past {{count}} day are included.",
                      other:
                        "Only instances active within the past {{count}} days are included.",
                    },
                    EnterpriseLicenseUsageUtil.InstanceUsageFreshnessInDays,
                  )}
                </div>
                <div className="mt-2">
                  <LicenseStatusPill
                    expiresAt={license?.expiresAt}
                    reminderDays={reminderDays}
                  />
                </div>
              </div>
              <div>
                <div className="text-sm text-gray-500">
                  {translator.translateText("Master admin contacts")}
                </div>
                <div className="mt-2">
                  {masterAdminEmails.length === 0 ? (
                    <div className="flex items-start gap-2 text-sm text-gray-500">
                      <Icon
                        icon={IconProp.Info}
                        className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
                      />
                      <span>
                        {translator.translateText(
                          "No master admin emails synced yet. The customer's instances report their master admins once a day. Until then, license notifications go to the license's contacts only.",
                        )}
                      </span>
                    </div>
                  ) : (
                    <div className="flex flex-wrap gap-2">
                      {masterAdminEmails.map(
                        (email: string, index: number): ReactElement => {
                          return (
                            <a
                              key={index}
                              href={`mailto:${email}`}
                              className="inline-flex items-center gap-1.5 rounded-full bg-gray-100 px-3 py-1 text-sm text-gray-700 hover:bg-gray-200"
                            >
                              <Icon
                                icon={IconProp.Email}
                                className="h-3.5 w-3.5 text-gray-500"
                              />
                              {email}
                            </a>
                          );
                        },
                      )}
                    </div>
                  )}
                </div>
                <div className="mt-3 text-sm text-gray-500">
                  {translator.translateText(
                    "Besides the license's contacts, these master admins get the renewal email, the expiry reminders, and a weekly email while the license is over its user limit.",
                  )}
                </div>
              </div>
            </div>
          )}
        </Card>

        <ModelTable<EnterpriseLicenseInstance>
          modelType={EnterpriseLicenseInstance}
          modelAPI={AdminModelAPI}
          userPreferencesKey="admin-enterprise-license-instances-table"
          id="enterprise-license-instances-table"
          name="Enterprise License Instances"
          isDeleteable={true}
          isEditable={false}
          isCreateable={false}
          isViewable={false}
          showRefreshButton={true}
          refreshToggle={instanceTableRefreshCounter.toString()}
          onFetchSuccess={async () => {
            /* Keep the rows, status snapshot and headline count together. */
            await refreshUsageSnapshot();
          }}
          query={{
            enterpriseLicenseId: modelId,
          }}
          cardProps={{
            title: t("pages.enterpriseLicenseView.instancesCardTitle"),
            description: t(
              "pages.enterpriseLicenseView.instancesCardDescription",
            ),
          }}
          noItemsMessage={t("pages.enterpriseLicenseView.noInstances")}
          filters={[
            {
              field: {
                host: true,
              },
              title: "Host",
              type: FieldType.Text,
            },
            {
              field: {
                oneuptimeVersion: true,
              },
              title: "Version",
              type: FieldType.Text,
            },
            {
              field: {
                lastReportedAt: true,
              },
              title: "Last Reported At",
              type: FieldType.DateTime,
            },
          ]}
          columns={[
            {
              field: {
                host: true,
              },
              title: "Host",
              type: FieldType.Text,
              noValueMessage: "Unknown",
            },
            {
              field: {
                instanceId: true,
              },
              title: "Instance ID",
              type: FieldType.Element,
              hideOnMobile: true,
              getElement: (item: EnterpriseLicenseInstance): ReactElement => {
                return (
                  <span className="font-mono text-xs text-gray-600">
                    {item.instanceId || <TableEmptyValue isSmall={true} />}
                  </span>
                );
              },
            },
            {
              field: {
                _id: true,
                createdAt: true,
                lastReportedAt: true,
              },
              title: "Status",
              type: FieldType.Element,
              getElement: (item: EnterpriseLicenseInstance): ReactElement => {
                return (
                  <EnterpriseLicenseInstanceStatusPill
                    instance={item}
                    isActive={
                      usageSnapshot
                        ? Boolean(
                            item.id &&
                              usageSnapshot.activeInstanceIds.includes(
                                item.id.toString(),
                              ),
                          )
                        : undefined
                    }
                  />
                );
              },
            },
            {
              field: {
                oneuptimeVersion: true,
              },
              title: "Version",
              type: FieldType.Element,
              getElement: (item: EnterpriseLicenseInstance): ReactElement => {
                if (!item.oneuptimeVersion) {
                  return (
                    <span className="text-sm text-gray-500">
                      {translator.translateText("Not reported")}
                    </span>
                  );
                }

                /*
                 * Without a known latest release there is nothing to compare
                 * against, and a bare version would read as "current" — which
                 * is exactly the wrong thing for support to conclude. Say so
                 * instead of staying silent.
                 */
                const isLatestReleaseKnown: boolean =
                  VersionUtil.isValid(latestReleaseVersion);

                const isOutdated: boolean = VersionUtil.isUpdateAvailable({
                  currentVersion: item.oneuptimeVersion,
                  latestVersion: latestReleaseVersion,
                });

                return (
                  <div className="flex items-center gap-2">
                    <span className="text-sm tabular-nums text-gray-700">
                      {VERSION_PREFIX}
                      {item.oneuptimeVersion}
                    </span>
                    {!isLatestReleaseKnown ? (
                      <span
                        className="shrink-0 rounded-full bg-gray-100 px-1.5 py-0.5 text-xs font-medium uppercase tracking-wide text-gray-500"
                        title={
                          translator.translateText(
                            "This installation does not know the latest OneUptime release, so it cannot tell whether this instance is behind.",
                          ) as string
                        }
                      >
                        {translator.translateText("Not compared")}
                      </span>
                    ) : isOutdated ? (
                      <span className="shrink-0 rounded-full bg-amber-50 px-1.5 py-0.5 text-xs font-medium uppercase tracking-wide text-amber-800">
                        {translator.translateText("Outdated")}
                      </span>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            },
            {
              field: {
                userCount: true,
              },
              title: "Users",
              type: FieldType.Number,
            },
            {
              field: {
                masterAdminEmails: true,
              },
              title: "Master Admins",
              type: FieldType.Element,
              getElement: (item: EnterpriseLicenseInstance): ReactElement => {
                const emails: Array<string> = item.masterAdminEmails || [];

                if (emails.length === 0) {
                  return (
                    <span className="text-gray-500">
                      {translator.translateText("Not synced yet")}
                    </span>
                  );
                }

                return (
                  <div className="space-y-0.5">
                    {emails.map(
                      (email: string, index: number): ReactElement => {
                        return (
                          <div key={index} className="text-sm text-gray-700">
                            {email}
                          </div>
                        );
                      },
                    )}
                  </div>
                );
              },
            },
            {
              field: {
                _id: true,
                createdAt: true,
                lastReportedAt: true,
              },
              title: "Last Activity",
              type: FieldType.Element,
              hideOnMobile: true,
              getElement: (item: EnterpriseLicenseInstance): ReactElement => {
                const lastCommunicatedAt: Date | undefined =
                  EnterpriseLicenseUsageUtil.getInstanceLastCommunicatedAt(
                    item,
                  );

                if (!lastCommunicatedAt) {
                  return (
                    <span className="text-gray-500">
                      {translator.translateText("Never communicated")}
                    </span>
                  );
                }

                const isInactive: boolean = usageSnapshot
                  ? !(
                      item.id &&
                      usageSnapshot.activeInstanceIds.includes(
                        item.id.toString(),
                      )
                    )
                  : !EnterpriseLicenseUsageUtil.isInstanceCountedTowardsUsage(
                      item,
                      OneUptimeDate.getCurrentDate(),
                    );

                return (
                  <div>
                    <div className="text-sm text-gray-700">
                      {OneUptimeDate.getDateAsUserFriendlyFormattedString(
                        lastCommunicatedAt,
                      )}
                    </div>
                    {isInactive ? (
                      <div className="text-xs text-gray-500">
                        {translator.translateText(
                          "Inactive — not counted towards seats",
                        )}
                      </div>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            },
          ]}
        />

        <CustomerActivityTable
          licenseId={modelId}
          refreshToggle={activityRefreshCount.toString()}
        />

        <ModelDelete
          modelType={EnterpriseLicense}
          modelId={modelId}
          modelAPI={AdminModelAPI}
          /*
           * The name the list's Delete gives it, company and masked key
           * (LicenseBulkCopy): the same license reads the same in both.
           */
          itemName={
            license
              ? getLicenseItemName({
                  companyName: license.companyName,
                  licenseKey: license.licenseKey,
                }) || undefined
              : undefined
          }
          onDeleteSuccess={() => {
            Navigation.navigate(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.ENTERPRISE_LICENSES] as Route,
              ),
            );
          }}
        />
      </div>
    </ModelPage>
  );
};

export default EnterpriseLicenseView;
