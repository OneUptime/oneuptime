import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import BadDataException from "Common/Types/Exception/BadDataException";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import API from "Common/UI/Utils/API/API";
import Footer, { FooterLink } from "Common/UI/Components/Footer/Footer";
import Icon from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import EditionLabel from "Common/UI/Components/EditionLabel/EditionLabel";
import UpdateStatusPill from "Common/UI/Components/UpdateStatus/UpdateStatusPill";
import { HOST, HTTP_PROTOCOL } from "Common/UI/Config";
import { useUpdateStatus } from "Common/UI/Utils/UpdateStatus";
import UpdateStatusUtil, {
  UpdateStatus,
} from "Common/Types/UpdateCheck/UpdateStatus";
import {
  getProductName,
  isProductRenamed,
} from "Common/UI/Utils/ProductBranding";
import {
  HelpPageLink,
  getHelpPageLink,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import { useHelpAndSupport } from "Common/UI/Utils/HelpAndSupport";
import React from "react";
import { useTranslation } from "react-i18next";
import LanguageSwitcher from "../LanguageSwitcher/LanguageSwitcher";
import { getDashboardPlugins } from "../../Enterprise/Plugins";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

interface VersionInfo {
  version?: string;
  commit?: string;
  error?: string;
}

const DashboardFooter: () => JSX.Element = () => {
  const { t } = useTranslation();
  const [showAboutModal, setShowAboutModal] = React.useState<boolean>(false);
  const [isAboutModalLoading, setIsAboutModalLoading] =
    React.useState<boolean>(false);
  const [versionInfo, setVersionInfo] = React.useState<VersionInfo>({});

  /*
   * Whether this installation should be upgraded - a newer release, or a
   * published security advisory that affects the version it runs - for a
   * master admin of a self-hosted installation (the server tells nobody
   * else). Drawn beside the edition pill, and only when there is something
   * to say, so the footer reads as it always did otherwise.
   */
  const updateStatus: UpdateStatus | null = useUpdateStatus();

  const updateLinks: Array<FooterLink> = UpdateStatusUtil.isShownInFooter(
    updateStatus,
  )
    ? [
        {
          content: <UpdateStatusPill status={updateStatus} />,
        },
      ]
    : [];

  const fetchVersions: PromiseVoidFunction = async (): Promise<void> => {
    setIsAboutModalLoading(true);

    try {
      const version: JSONObject = await fetchAppVersion("/api");
      setVersionInfo({
        version: version["version"] as string,
        commit: version["commit"] as string,
      });
    } catch (err) {
      setVersionInfo({
        // One sentence, with the language's own colon before the reason.
        error: t("footer.versionUnavailableWithError", {
          error: (err as Error).message,
        }),
      });
    }

    setIsAboutModalLoading(false);
  };

  const fetchAppVersion: (appName: string) => Promise<JSONObject> = async (
    appName: string,
  ): Promise<JSONObject> => {
    const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
      url: URL.fromString(`${HTTP_PROTOCOL}/${HOST}${appName}/version`),
    });

    if (response.data) {
      return response.data as JSONObject;
    }
    throw new BadDataException(t("footer.versionUnavailable"));
  };

  /*
   * An installation that goes by a name of its own (ProductBranding) is not
   * OneUptime to the people using it: its footer leaves out OneUptime's
   * support desk, OneUptime's legal terms and the OneUptime edition pill
   * (master admins manage the license from the Admin Dashboard), and the
   * copyright line carries its own name.
   */
  const isRenamed: boolean = isProductRenamed();

  const editionLinks: Array<FooterLink> = [
    {
      /*
       * The Enterprise plugin's license details, read here in render
       * (never at module load); the Community stub has none.
       */
      content: (
        <EditionLabel licenseDetails={getDashboardPlugins().LicenseDetails} />
      ),
    },
  ];

  /*
   * Help and Support: OneUptime's support page by default, the server's own
   * help page where its admins set one, or nothing where they hid it (Admin
   * Dashboard > Settings > Help and Support, #10864). A renamed installation
   * leaves OneUptime's out, as it always did, and shows its own.
   */
  const helpPage: HelpPageLink | null = getHelpPageLink(useHelpAndSupport(), {
    isProductRenamed: isRenamed,
  });

  const helpLinks: Array<FooterLink> = helpPage
    ? [
        {
          title: (
            <span className="inline-flex items-center gap-1.5 text-gray-500 hover:text-gray-900 transition-colors">
              <Icon icon={IconProp.Help} className="h-3.5 w-3.5" />
              {t("footer.helpSupport")}
            </span>
          ),
          to: URL.fromStringLenient(helpPage.url),
          openInNewTab: true,
        },
      ]
    : [];

  const oneUptimeLinks: Array<FooterLink> = [
    {
      title: (
        <span className="inline-flex items-center gap-1.5 text-gray-500 hover:text-gray-900 transition-colors">
          <Icon icon={IconProp.ShieldCheck} className="h-3.5 w-3.5" />
          {t("footer.legal")}
        </span>
      ),
      to: URL.fromString("https://oneuptime.com/legal"),
      openInNewTab: true,
    },
  ];

  return (
    <>
      <Footer
        className="bg-gray-50/50 border-t border-gray-100 px-8"
        copyright={isRenamed ? getProductName() : t("footer.copyright")}
        links={[
          ...(isRenamed ? [] : editionLinks),
          ...updateLinks,
          ...helpLinks,
          ...(isRenamed ? [] : oneUptimeLinks),
          {
            title: (
              <span className="inline-flex items-center gap-1.5 text-gray-500 hover:text-gray-900 transition-colors">
                <Icon icon={IconProp.Info} className="h-3.5 w-3.5" />
                {t("footer.version")}
              </span>
            ),
            onClick: async () => {
              setShowAboutModal(true);
              await fetchVersions();
            },
          },
          {
            content: <LanguageSwitcher />,
          },
        ]}
      />

      {showAboutModal ? (
        <ConfirmModal
          title={t("footer.versionModalTitle")}
          isTitleTranslated={true}
          description={
            versionInfo.error ? (
              <div className="text-sm text-red-600">{versionInfo.error}</div>
            ) : (
              <div className="rounded-lg border border-gray-100 bg-gray-50/50 divide-y divide-gray-100">
                <div className="flex items-center justify-between px-4 py-3">
                  <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
                    {t("footer.versionLabel")}
                  </span>
                  <span className="font-mono text-sm text-gray-900">
                    {versionInfo.version || <EmptyValue />}
                  </span>
                </div>
                <div className="flex items-center justify-between px-4 py-3">
                  <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
                    {t("footer.commitLabel")}
                  </span>
                  <span className="font-mono text-sm text-gray-900">
                    {versionInfo.commit || <EmptyValue />}
                  </span>
                </div>
              </div>
            )
          }
          isLoading={isAboutModalLoading}
          submitButtonText={t("common.close")}
          onSubmit={() => {
            return setShowAboutModal(false);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default DashboardFooter;
