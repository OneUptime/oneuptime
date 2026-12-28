import LicenseSection from "./LicenseSection";
import OneUptimeDate from "Common/Types/Date";
import {
  EnterpriseLicensePageDetails,
  EnterpriseLicensePageInstallation,
  EnterpriseLicensePageOfflineInstallation,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export const LICENSE_INSTALLATIONS_TEST_ID: string =
  "enterprise-license-installations";
export const NO_INSTALLATIONS_TEST_ID: string =
  "enterprise-license-no-installations";

export interface ComponentProps {
  details: EnterpriseLicensePageDetails;
}

/*
 * Where the license is in use: each installation that activated it online,
 * as it last reported to OneUptime, and each installation offline license
 * tokens were made for. The outcome of the steps above: an installation the
 * person activated shows here.
 */
const LicenseInstallations: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  const installations: Array<EnterpriseLicensePageInstallation> =
    props.details.installations;
  const offlineInstallations: Array<EnterpriseLicensePageOfflineInstallation> =
    props.details.offlineInstallations;

  return (
    <LicenseSection
      title={t("enterpriseLicense.installationsTitle")}
      description={t("enterpriseLicense.installationsDescription")}
      testId={LICENSE_INSTALLATIONS_TEST_ID}
    >
      {installations.length === 0 && offlineInstallations.length === 0 ? (
        <p
          className="text-sm text-gray-600"
          data-testid={NO_INSTALLATIONS_TEST_ID}
        >
          {t("enterpriseLicense.noInstallations")}
        </p>
      ) : (
        <ul className="divide-y divide-gray-200">
          {installations.map(
            (
              installation: EnterpriseLicensePageInstallation,
              index: number,
            ): ReactElement => {
              return (
                <li
                  key={`online-${index}`}
                  className="flex flex-col gap-1 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
                  data-testid="enterprise-license-installation"
                >
                  <div className="min-w-0">
                    <p className="break-words text-sm font-medium text-gray-900">
                      {installation.host ? (
                        <bdi>{installation.host}</bdi>
                      ) : (
                        t("enterpriseLicense.unnamedInstallation")
                      )}
                    </p>
                    <p className="flex flex-wrap gap-x-3 text-sm text-gray-500">
                      {installation.version ? (
                        <span>
                          {t("enterpriseLicense.installationVersion", {
                            version: installation.version,
                          })}
                        </span>
                      ) : (
                        <></>
                      )}
                      {installation.userCount !== null ? (
                        <span>
                          {t("enterpriseLicense.installationUsers", {
                            count: installation.userCount,
                            users: translator.formatNumber(
                              installation.userCount,
                            ),
                          })}
                        </span>
                      ) : (
                        <></>
                      )}
                    </p>
                  </div>
                  <p className="text-sm text-gray-500 sm:text-end">
                    {installation.lastReportedAt
                      ? t("enterpriseLicense.lastReported", {
                          date: OneUptimeDate.getDateAsLocalFormattedString(
                            installation.lastReportedAt,
                            true,
                          ),
                        })
                      : t("enterpriseLicense.notReportedYet")}
                  </p>
                </li>
              );
            },
          )}
          {offlineInstallations.map(
            (
              installation: EnterpriseLicensePageOfflineInstallation,
            ): ReactElement => {
              return (
                <li
                  key={`offline-${installation.instanceId}`}
                  className="flex flex-col gap-1 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
                  data-testid="enterprise-license-offline-installation"
                >
                  <div className="min-w-0">
                    <p
                      dir="ltr"
                      className="break-all text-start font-mono text-sm text-gray-900"
                    >
                      {installation.instanceId}
                    </p>
                    <p className="text-sm text-gray-500">
                      {t("enterpriseLicense.offlineInstallation")}
                    </p>
                  </div>
                  <p className="text-sm text-gray-500 sm:text-end">
                    {installation.lastIssuedAt
                      ? t("enterpriseLicense.tokenCreatedOn", {
                          date: OneUptimeDate.getDateAsLocalFormattedString(
                            installation.lastIssuedAt,
                            true,
                          ),
                        })
                      : ""}
                  </p>
                </li>
              );
            },
          )}
        </ul>
      )}
    </LicenseSection>
  );
};

export default LicenseInstallations;
