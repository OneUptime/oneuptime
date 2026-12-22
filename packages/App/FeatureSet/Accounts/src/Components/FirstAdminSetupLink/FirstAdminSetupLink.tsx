import ProductLogo from "Common/UI/Components/ProductLogo/ProductLogo";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * THE REGISTER PAGE OF A SELF-HOSTED SERVER THAT HAS NO ACCOUNT YET, OPENED
 * WITHOUT ITS SETUP LINK (#12837, Common/Types/Accounts/FirstAdminSetup).
 *
 * Only a link that holds the server's setup token creates its first
 * account, which becomes its admin, so the page draws no form that could
 * only be refused. It says who can create the account, and where the person
 * who installed the server finds the link again. The same for everyone who
 * opens it: it names no token, and no account.
 */

export const FIRST_ADMIN_SETUP_LINK_TEST_ID: string =
  "register-setup-link-needed";

const FirstAdminSetupLink: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();

  return (
    <div className="flex min-h-full flex-col justify-center px-4 py-8 sm:px-6 sm:py-12 lg:px-8">
      <div className="mx-auto w-full max-w-md">
        <ProductLogo />
        <h1 className="mt-5 text-center text-2xl font-semibold tracking-tight text-gray-900 sm:mt-6 sm:text-3xl">
          {t("register.setupLinkTitle")}
        </h1>
        <p
          className="mx-auto mt-3 max-w-md text-balance text-center text-sm leading-6 text-gray-600"
          data-testid="register-subtitle"
        >
          {t("register.setupLinkSubtitle")}
        </p>
      </div>

      <div className="mx-auto mt-6 w-full max-w-md sm:mt-8">
        <div
          className="rounded-xl border border-gray-200 bg-white px-4 py-6 text-sm text-gray-600 shadow-sm sm:px-8 sm:py-8"
          data-testid={FIRST_ADMIN_SETUP_LINK_TEST_ID}
        >
          <p className="text-gray-900">{t("register.setupLinkOpen")}</p>
          <p className="mt-4">{t("register.setupLinkPrintAgain")}</p>
          <ul className="mt-2 list-disc space-y-1 ps-5">
            <li>{t("register.setupLinkDockerCompose")}</li>
            <li>{t("register.setupLinkKubernetes")}</li>
            <li>{t("register.setupLinkLog")}</li>
          </ul>
        </div>
      </div>
    </div>
  );
};

export default FirstAdminSetupLink;
