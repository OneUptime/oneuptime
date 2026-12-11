import { ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL } from "../../Utils/ApiPaths";
import {
  LICENSE_KEY_FILE_NAME,
  LicenseStanding,
  LicenseStandingNow,
  getLicenseStanding,
} from "../../Utils/EnterpriseLicensePage";
import LicenseSection from "./LicenseSection";
import MailtoSentence from "./MailtoSentence";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import {
  EnterpriseLicenseKeyAction,
  EnterpriseLicensePageDetails,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import { JSONObject } from "Common/Types/JSON";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import downloadFile from "Common/UI/Utils/DownloadFile";
import useClipboardCopy, {
  ClipboardCopy,
} from "Common/UI/Utils/UseClipboardCopy";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

export const LICENSE_OVERVIEW_TEST_ID: string = "enterprise-license-overview";
export const LICENSE_KEY_TEST_ID: string = "enterprise-license-key";
export const LICENSE_KEY_SHOW_TEST_ID: string = "enterprise-license-key-show";
export const LICENSE_KEY_COPY_TEST_ID: string = "enterprise-license-key-copy";
export const LICENSE_KEY_DOWNLOAD_TEST_ID: string =
  "enterprise-license-key-download";
export const LICENSE_KEY_ERROR_TEST_ID: string = "enterprise-license-key-error";

export interface ComponentProps {
  details: EnterpriseLicensePageDetails;
  token: string;
  now: Date;
}

/*
 * The license at a glance: where it stands, who it is for, until when and
 * for how many users - and its key. The key is not in the page until the
 * person shows, copies or downloads it: then it is asked for once, and the
 * license server notes that it was.
 */
const LicenseOverview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  const clipboard: ClipboardCopy = useClipboardCopy();

  const [licenseKey, setLicenseKey] = useState<string>("");
  const [isKeyShown, setIsKeyShown] = useState<boolean>(false);
  const [busyAction, setBusyAction] =
    useState<EnterpriseLicenseKeyAction | null>(null);
  const [keyError, setKeyError] = useState<string>("");

  const details: EnterpriseLicensePageDetails = props.details;
  const standing: LicenseStandingNow = getLicenseStanding(details, props.now);

  const expiresOn: string = OneUptimeDate.getDateAsLocalFormattedString(
    details.expiresAt,
    true,
  );
  const graceEndsOn: string = OneUptimeDate.getDateAsLocalFormattedString(
    details.graceEndsAt,
    true,
  );

  // The key, from the page if it was asked for already, else from the server.
  const fetchLicenseKey: (
    action: EnterpriseLicenseKeyAction,
  ) => Promise<string> = async (
    action: EnterpriseLicenseKeyAction,
  ): Promise<string> => {
    if (licenseKey) {
      return licenseKey;
    }

    setBusyAction(action);
    setKeyError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromURL(ENTERPRISE_LICENSE_PAGE_LICENSE_KEY_API_URL),
          data: { token: props.token, action: action },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setKeyError(API.getFriendlyMessage(response));
        return "";
      }

      const key: unknown = response.data["licenseKey"];

      if (typeof key !== "string" || !key) {
        setKeyError(t("enterpriseLicense.keyCouldNotBeRead"));
        return "";
      }

      setLicenseKey(key);
      return key;
    } catch (err) {
      setKeyError(API.getFriendlyMessage(err));
      return "";
    } finally {
      setBusyAction(null);
    }
  };

  const showOrHideKey: () => Promise<void> = async (): Promise<void> => {
    if (isKeyShown) {
      setIsKeyShown(false);
      return;
    }

    if (await fetchLicenseKey(EnterpriseLicenseKeyAction.Show)) {
      setIsKeyShown(true);
    }
  };

  const copyKey: () => Promise<void> = async (): Promise<void> => {
    const key: string = await fetchLicenseKey(EnterpriseLicenseKeyAction.Copy);

    if (!key) {
      return;
    }

    // A browser that refused the copy shows the key, to be copied by hand.
    if (!(await clipboard.copy(key))) {
      setIsKeyShown(true);
    }
  };

  const downloadKey: () => Promise<void> = async (): Promise<void> => {
    const key: string = await fetchLicenseKey(
      EnterpriseLicenseKeyAction.Download,
    );

    if (key) {
      downloadFile({ content: `${key}\n`, filename: LICENSE_KEY_FILE_NAME });
    }
  };

  let standingPill: ReactElement;
  // What to do about it. An active license has nothing: its date is under Valid until.
  let standingSentence: string | null = null;

  switch (standing.standing) {
    case LicenseStanding.ExpiringSoon:
      standingPill = (
        <Pill
          text={t("enterpriseLicense.expiresInDays", {
            count: standing.daysLeft,
          })}
          isUserContent={true}
          tone={PillTone.Warning}
        />
      );
      standingSentence = t("enterpriseLicense.expiringSoonSentence", {
        date: expiresOn,
      });
      break;
    case LicenseStanding.InGracePeriod:
      standingPill = (
        <Pill
          text={t("enterpriseLicense.gracePeriod")}
          isUserContent={true}
          tone={PillTone.Warning}
        />
      );
      standingSentence = t("enterpriseLicense.gracePeriodSentence", {
        date: expiresOn,
        graceDate: graceEndsOn,
      });
      break;
    case LicenseStanding.Expired:
      standingPill = (
        <Pill
          text={t("enterpriseLicense.expired")}
          isUserContent={true}
          tone={PillTone.Danger}
        />
      );
      standingSentence = t("enterpriseLicense.expiredSentence", {
        date: expiresOn,
      });
      break;
    default:
      standingPill = (
        <Pill
          text={t("enterpriseLicense.active")}
          isUserContent={true}
          tone={PillTone.Success}
        />
      );
  }

  let users: string;

  if (details.userLimit && details.userCount !== null) {
    users = t("enterpriseLicense.usersOfLimit", {
      users: translator.formatNumber(details.userCount),
      limit: translator.formatNumber(details.userLimit),
    });
  } else if (details.userLimit) {
    users = t("enterpriseLicense.usersUpTo", {
      limit: translator.formatNumber(details.userLimit),
    });
  } else {
    users = t("enterpriseLicense.noUserLimit");
  }

  const isOverLimit: boolean = Boolean(
    details.userLimit &&
      details.userCount !== null &&
      details.userCount > details.userLimit,
  );

  const facts: Array<{ label: string; value: ReactNode; testId: string }> = [
    {
      label: t("enterpriseLicense.licensedTo"),
      value: <bdi>{details.companyName}</bdi>,
      testId: "enterprise-license-company",
    },
    {
      label: t("enterpriseLicense.validUntil"),
      value: expiresOn,
      testId: "enterprise-license-expires",
    },
    {
      label: t("enterpriseLicense.users"),
      value: users,
      testId: "enterprise-license-users",
    },
  ];

  let copyTitle: string = t("enterpriseLicense.copyKey");

  if (clipboard.isCopied) {
    copyTitle = t("enterpriseLicense.copied");
  } else if (clipboard.isFailed) {
    copyTitle = t("enterpriseLicense.copyFailed");
  }

  return (
    <LicenseSection
      title={t("enterpriseLicense.overviewTitle")}
      testId={LICENSE_OVERVIEW_TEST_ID}
    >
      <div className="flex flex-wrap items-center gap-2">
        {standingPill}
        {details.isEvaluation ? (
          <Pill
            text={t("enterpriseLicense.evaluation")}
            isUserContent={true}
            tone={PillTone.Info}
          />
        ) : (
          <></>
        )}
      </div>
      {standingSentence ? (
        <p
          className="mt-2 text-sm text-gray-600"
          data-testid="enterprise-license-standing"
        >
          {standingSentence}
        </p>
      ) : (
        <></>
      )}
      {details.isEvaluation ? (
        <p
          className="mt-1 text-sm text-gray-600"
          data-testid="enterprise-license-evaluation"
        >
          {t("enterpriseLicense.evaluationSentence")}
        </p>
      ) : (
        <></>
      )}

      <dl className="mt-5 grid grid-cols-1 gap-4 sm:grid-cols-3">
        {facts.map(
          (fact: {
            label: string;
            value: ReactNode;
            testId: string;
          }): ReactElement => {
            return (
              <div key={fact.testId} className="min-w-0">
                <dt className="text-sm text-gray-500">{fact.label}</dt>
                <dd
                  className="mt-1 break-words text-sm font-medium text-gray-900"
                  data-testid={fact.testId}
                >
                  {fact.value}
                </dd>
              </div>
            );
          },
        )}
      </dl>
      {isOverLimit ? (
        <p
          className="mt-3 text-sm text-amber-800"
          data-testid="enterprise-license-over-limit"
        >
          {t("enterpriseLicense.overLimitSentence")}
        </p>
      ) : (
        <></>
      )}

      <div className="mt-6 border-t border-gray-200 pt-5">
        <h3 className="text-sm font-medium text-gray-900">
          {t("enterpriseLicense.licenseKey")}
        </h3>
        <div className="mt-2 flex flex-col gap-3 md:flex-row md:items-center">
          <code
            dir="ltr"
            className="block min-w-0 flex-1 select-all break-all rounded-md border border-gray-200 bg-gray-50 px-3 py-2 font-mono text-sm text-gray-900"
            data-testid={LICENSE_KEY_TEST_ID}
          >
            {isKeyShown && licenseKey ? licenseKey : details.maskedLicenseKey}
          </code>
          <div className="flex flex-wrap gap-2">
            <Button
              title={
                isKeyShown
                  ? t("enterpriseLicense.hideKey")
                  : t("enterpriseLicense.showKey")
              }
              isTitleTranslated={true}
              icon={isKeyShown ? IconProp.EyeSlash : IconProp.Eye}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Normal}
              isLoading={busyAction === EnterpriseLicenseKeyAction.Show}
              dataTestId={LICENSE_KEY_SHOW_TEST_ID}
              onClick={() => {
                void showOrHideKey();
              }}
            />
            <Button
              title={copyTitle}
              isTitleTranslated={true}
              icon={clipboard.isCopied ? IconProp.Check : IconProp.Copy}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Normal}
              isLoading={busyAction === EnterpriseLicenseKeyAction.Copy}
              dataTestId={LICENSE_KEY_COPY_TEST_ID}
              onClick={() => {
                void copyKey();
              }}
            />
            <Button
              title={t("enterpriseLicense.downloadKey")}
              isTitleTranslated={true}
              icon={IconProp.Download}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Normal}
              isLoading={busyAction === EnterpriseLicenseKeyAction.Download}
              dataTestId={LICENSE_KEY_DOWNLOAD_TEST_ID}
              onClick={() => {
                void downloadKey();
              }}
            />
          </div>
        </div>
        {keyError ? (
          <p
            className="mt-2 text-sm text-red-700"
            role="alert"
            data-testid={LICENSE_KEY_ERROR_TEST_ID}
          >
            <ErrorInSentence message={keyError} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}
        <p className="mt-2 text-xs text-gray-500">
          {t("enterpriseLicense.keyNote")}
        </p>
      </div>

      <p className="mt-5 text-sm text-gray-600">
        <MailtoSentence
          sentence={
            details.isEvaluation
              ? "enterpriseLicense.evaluationContactSales"
              : "enterpriseLicense.contactSales"
          }
        />
      </p>
    </LicenseSection>
  );
};

export default LicenseOverview;
