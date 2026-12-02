import { FORGOT_PASSWORD_API_URL } from "../Utils/ApiPaths";
import { WebmailProvider, getWebmailProvider } from "../Utils/WebmailProvider";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ModelForm, { FormType } from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon, { IconType, ThickProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import ProductLogo from "Common/UI/Components/ProductLogo/ProductLogo";
import AuthPage, {
  AUTH_PAGE_LINK_CLASS,
} from "Common/UI/Components/AuthPage/AuthPage";
import User from "Common/Models/DatabaseModels/User";
import { useServerCanSendEmail } from "Common/UI/Utils/ServerSending";
import CannotEmailNotice from "../Components/CannotEmailNotice/CannotEmailNotice";
import React, { MutableRefObject, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

export const FORGOT_PASSWORD_CANNOT_EMAIL_TEST_ID: string =
  "forgot-password-cannot-email";
export const FORGOT_PASSWORD_SENT_TEST_ID: string = "forgot-password-sent";
export const FORGOT_PASSWORD_TRY_ANOTHER_TEST_ID: string =
  "forgot-password-try-another-email";

/*
 * "Forgot your password": an email address, then "if an account uses this
 * address, we have emailed it a link". The API answers every address the
 * same - an account with a password is sent a reset link, one with none yet
 * a set-password link, and an address with no account nothing (#9260) - so
 * the page says the same to all of them, and says nothing about which
 * addresses have an account. A server that cannot send email yet - a fresh self-hosted one, until
 * its admin sets email up - says so before anyone types, and who can let
 * them in instead (GET /global-config/vars' canSendEmail). That is a fact
 * about the server, the same for everyone who opens the page, so it says
 * nothing about any account; the API refuses every address alike too.
 */
const ForgotPassword: () => JSX.Element = () => {
  const { t } = useTranslation();
  const apiUrl: URL = FORGOT_PASSWORD_API_URL;

  const [isSuccess, setIsSuccess] = useState<boolean>(false);
  const [submittedEmail, setSubmittedEmail] = useState<string>("");
  const [formKey, setFormKey] = useState<number>(0);
  const askingFor: MutableRefObject<string> = useRef<string>("");
  const headingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);

  // False only once the server says it cannot send email; the form until then.
  const canSendEmail: boolean | null = useServerCanSendEmail();
  const cannotEmail: boolean = canSendEmail === false;

  useEffect(() => {
    if (isSuccess) {
      headingRef.current?.focus();
    }
  }, [isSuccess]);

  const webmailProvider: WebmailProvider | null = isSuccess
    ? getWebmailProvider(submittedEmail)
    : null;

  return (
    <AuthPage
      logo={<ProductLogo />}
      title={isSuccess ? undefined : t("forgotPassword.title")}
      subtitle={
        isSuccess || cannotEmail ? undefined : t("forgotPassword.subtitle")
      }
      beforeCard={
        cannotEmail ? (
          <CannotEmailNotice
            testId={FORGOT_PASSWORD_CANNOT_EMAIL_TEST_ID}
            text={t("forgotPassword.cannotEmail")}
          />
        ) : undefined
      }
      hasCard={!cannotEmail}
      cardClassName={isSuccess ? "text-center" : undefined}
      cardTestId={
        isSuccess ? FORGOT_PASSWORD_SENT_TEST_ID : "forgot-password-card"
      }
      /*
       * The one way back to sign in, under the card as on the register
       * and SSO pages. The card used to have a second one, "Return to
       * Sign in.", a line above this "Sign in.".
       */
      footerTestId="forgot-password-sign-in"
      footer={
        <>
          {t("forgotPassword.rememberPasswordPrompt")}{" "}
          <Link
            to={new Route("/accounts/login")}
            className={AUTH_PAGE_LINK_CLASS}
          >
            {t("forgotPassword.loginLink")}
          </Link>
        </>
      }
    >
      {isSuccess ? (
        <div className="space-y-4 text-center" role="status">
          <div className="mb-2 flex justify-center">
            <div className="flex h-16 w-16 items-center justify-center rounded-full bg-indigo-100 ring-8 ring-indigo-50">
              <Icon
                icon={IconProp.Envelope}
                type={IconType.Info}
                thick={ThickProp.Thick}
                className="h-8 w-8"
              />
            </div>
          </div>

          <h1
            ref={headingRef}
            tabIndex={-1}
            className="text-xl font-semibold tracking-tight text-gray-900 text-balance focus:outline-none sm:text-2xl"
          >
            {t("forgotPassword.sentTitle")}
          </h1>

          {/*
           * Non-enumerating confirmation: never echoes the submitted address
           * and answers identically whether or not an account exists.
           */}
          <p className="text-sm leading-6 text-gray-600">
            {t("forgotPassword.successMessage")}
          </p>

          {webmailProvider && (
            <a
              href={webmailProvider.url}
              target="_blank"
              rel="noopener noreferrer"
              data-testid="forgot-password-open-webmail"
              className="mt-2 flex w-full items-center justify-center gap-2 rounded-md border border-transparent bg-indigo-600 px-3 py-2 text-base font-medium text-white shadow-sm transition-colors duration-150 ease-out hover:bg-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2 md:text-sm"
            >
              {t("register.verifyEmailOpenProvider", {
                provider: webmailProvider.name,
              })}
              <Icon icon={IconProp.ExternalLink} className="h-4 w-4" />
              <span className="sr-only">
                {t("register.verifyEmailOpensInNewTab")}
              </span>
            </a>
          )}

          <Button
            title={t("forgotPassword.tryAnotherEmail")}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId={FORGOT_PASSWORD_TRY_ANOTHER_TEST_ID}
            style={{ width: "100%", marginInlineStart: "0px" }}
            onClick={() => {
              setIsSuccess(false);
              setSubmittedEmail("");
              askingFor.current = "";
              setFormKey((current: number) => {
                return current + 1;
              });
            }}
          />
        </div>
      ) : (
        <ModelForm<User>
          key={formKey}
          modelType={User}
          name="Forgot Password"
          id="login-form"
          createOrUpdateApiUrl={apiUrl}
          fields={[
            {
              field: {
                email: true,
              },
              title: t("common.email"),
              fieldType: FormFieldSchemaType.Email,
              required: true,
              disableSpellCheck: true,
            },
          ]}
          onBeforeCreate={(data: User) => {
            askingFor.current = data.email?.toString() || "";
            return Promise.resolve(data);
          }}
          onSuccess={() => {
            setSubmittedEmail(askingFor.current);
            setIsSuccess(true);
          }}
          submitButtonText={t("forgotPassword.submitButton")}
          formType={FormType.Create}
          maxPrimaryButtonWidth={true}
        />
      )}
    </AuthPage>
  );
};

export default ForgotPassword;
