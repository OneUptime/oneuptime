import { SEND_MAGIC_LINK_API_URL } from "../Utils/ApiPaths";
import { WebmailProvider, getWebmailProvider } from "../Utils/WebmailProvider";
import AuthPage, {
  AUTH_PAGE_LINK_CLASS,
} from "Common/UI/Components/AuthPage/AuthPage";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import { SignInMethodsRead, useSignInMethods } from "../Utils/SignInMethods";
import Route from "Common/Types/API/Route";
import { MAGIC_LINK_EXPIRY_MINUTES } from "Common/Types/Accounts/MagicLink";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Captcha from "Common/UI/Components/Captcha/Captcha";
import ModelForm, {
  FormType,
  ModelField,
} from "Common/UI/Components/Forms/ModelForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon, { IconType, ThickProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import ProductLogo from "Common/UI/Components/ProductLogo/ProductLogo";
import {
  CAPTCHA_ENABLED,
  CAPTCHA_SITE_KEY,
  DASHBOARD_URL,
} from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import UserUtil from "Common/UI/Utils/User";
import { useServerCanSendEmail } from "Common/UI/Utils/ServerSending";
import User from "Common/Models/DatabaseModels/User";
import CannotEmailNotice from "../Components/CannotEmailNotice/CannotEmailNotice";
import React, { MutableRefObject, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

export const MAGIC_LINK_FORM_TEST_ID: string = "magic-link-form";
export const MAGIC_LINK_SENT_TEST_ID: string = "magic-link-sent";
export const MAGIC_LINK_SEND_ANOTHER_TEST_ID: string =
  "magic-link-send-another";
export const MAGIC_LINK_CANNOT_EMAIL_TEST_ID: string =
  "magic-link-cannot-email";

const EMAIL_SENTINEL: string = "__ONEUPTIME_EMAIL__";

/*
 * "Sign in with a link", reached from the sign-in page's "Email me a sign-in
 * link" (Common/Types/Accounts/MagicLink): an email address, then "Check your
 * email". The server answers the same whether or not the address has an
 * account - it says nothing about who has one - so the page says "if": a
 * reader who mistyped their address is told where else to look.
 *
 * Offered only where the server takes sign-in links. Anywhere else - a
 * master admin turned them off, or the server requires single sign-on - the
 * page sends its reader to the sign-in page, which offers what the server
 * does take.
 *
 * A server that cannot send email yet says so in place of the form, and who
 * can let the reader in (GET /global-config/vars' canSendEmail): the same
 * for everyone, so nothing about any account.
 */
const MagicLinkPage: () => JSX.Element = () => {
  const { t } = useTranslation();

  const signInMethodsRead: SignInMethodsRead = useSignInMethods();

  // False only once the server says it cannot send email; the form until then.
  const canSendEmail: boolean | null = useServerCanSendEmail();
  const cannotEmail: boolean = canSendEmail === false;

  // The address the latest link was asked for: shown once it is sent.
  const [sentTo, setSentTo] = useState<string | null>(null);
  const askingFor: MutableRefObject<string> = useRef<string>("");
  const headingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);

  // Asking again starts from an empty form.
  const [formKey, setFormKey] = useState<number>(0);

  const isCaptchaEnabled: boolean =
    CAPTCHA_ENABLED && Boolean(CAPTCHA_SITE_KEY);

  const [shouldResetCaptcha, setShouldResetCaptcha] = useState<boolean>(false);
  const [captchaResetSignal, setCaptchaResetSignal] = useState<number>(0);

  /*
   * A server that takes no sign-in links. Only when it said so: an answer
   * that could not be read leaves the form, and the server decides.
   */
  const isMagicLinkLoginUnavailable: boolean =
    !signInMethodsRead.isReading &&
    signInMethodsRead.signInMethods !== null &&
    !signInMethodsRead.signInMethods.isMagicLinkLoginEnabled;

  useEffect(() => {
    if (UserUtil.isLoggedIn()) {
      Navigation.navigate(DASHBOARD_URL);
    }
  }, []);

  useEffect(() => {
    if (isMagicLinkLoginUnavailable) {
      Navigation.navigate(new Route("/accounts/login"));
    }
  }, [isMagicLinkLoginUnavailable]);

  useEffect(() => {
    if (sentTo) {
      headingRef.current?.focus();
    }
  }, [sentTo]);

  if (signInMethodsRead.isReading || isMagicLinkLoginUnavailable) {
    return <AuthPageSkeleton fields={1} />;
  }

  let fields: Array<ModelField<User>> = [
    {
      field: {
        email: true,
      },
      title: t("common.email"),
      fieldType: FormFieldSchemaType.Email,
      placeholder: "jeff@example.com",
      required: true,
      disableSpellCheck: true,
      dataTestId: "email",
    },
  ];

  // The request emails an address its caller names, so it carries the captcha where it is on.
  if (isCaptchaEnabled) {
    fields = fields.concat([
      {
        overrideField: {
          captchaToken: true,
        },
        overrideFieldKey: "captchaToken",
        fieldType: FormFieldSchemaType.CustomComponent,
        title: t("captcha.title"),
        description: t("captcha.description"),
        required: true,
        showEvenIfPermissionDoesNotExist: true,
        getCustomElement: (
          _values: FormValues<User>,
          customProps: CustomElementProps,
        ) => {
          return (
            <Captcha
              siteKey={CAPTCHA_SITE_KEY}
              resetSignal={captchaResetSignal}
              error={customProps.error}
              onTokenChange={(token: string) => {
                customProps.onChange?.(token);
              }}
              onBlur={customProps.onBlur}
            />
          );
        },
      },
    ]);
  }

  const webmailProvider: WebmailProvider | null = sentTo
    ? getWebmailProvider(sentTo)
    : null;

  const getSentSentence: (address: string) => React.ReactNode = (
    address: string,
  ): React.ReactNode => {
    const parts: Array<string> = t("magicLink.sent", {
      email: EMAIL_SENTINEL,
      minutes: MAGIC_LINK_EXPIRY_MINUTES,
    }).split(EMAIL_SENTINEL);

    if (parts.length !== 2) {
      return t("magicLink.sent", {
        email: address,
        minutes: MAGIC_LINK_EXPIRY_MINUTES,
      });
    }

    return (
      <>
        {parts[0]}
        <strong className="font-semibold text-gray-900 [overflow-wrap:anywhere]">
          <bdi>{address}</bdi>
        </strong>
        {parts[1]}
      </>
    );
  };

  return (
    <AuthPage
      logo={<ProductLogo />}
      title={sentTo ? undefined : t("magicLink.title")}
      subtitle={sentTo || cannotEmail ? undefined : t("magicLink.subtitle")}
      beforeCard={
        cannotEmail ? (
          <CannotEmailNotice
            testId={MAGIC_LINK_CANNOT_EMAIL_TEST_ID}
            text={t("magicLink.cannotEmail")}
          />
        ) : undefined
      }
      hasCard={!cannotEmail}
      cardClassName={sentTo ? "text-center" : undefined}
      /*
       * The way back to the password, under the card as on the forgot
       * password page.
       */
      footerTestId="magic-link-sign-in"
      footer={
        <>
          {t("magicLink.knowPasswordPrompt")}{" "}
          <Link
            to={new Route("/accounts/login")}
            className={AUTH_PAGE_LINK_CLASS}
          >
            {t("magicLink.loginLink")}
          </Link>
        </>
      }
    >
      {sentTo ? (
        <div
          className="space-y-4 text-center text-sm text-gray-600"
          data-testid={MAGIC_LINK_SENT_TEST_ID}
          role="status"
        >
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
            {t("magicLink.sentTitle")}
          </h1>

          <p className="break-words leading-6">{getSentSentence(sentTo)}</p>

          <p className="text-gray-500">{t("magicLink.notReceived")}</p>

          {webmailProvider && (
            <a
              href={webmailProvider.url}
              target="_blank"
              rel="noopener noreferrer"
              data-testid="magic-link-open-webmail"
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
            title={t("magicLink.sendAnother")}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId={MAGIC_LINK_SEND_ANOTHER_TEST_ID}
            style={{ width: "100%", marginInlineStart: "0px" }}
            onClick={() => {
              setSentTo(null);
              setFormKey(formKey + 1);
            }}
          />
        </div>
      ) : (
        <div data-testid={MAGIC_LINK_FORM_TEST_ID}>
          <ModelForm<User>
            key={formKey}
            modelType={User}
            id="magic-link-form"
            name="Sign-In Link"
            createOrUpdateApiUrl={SEND_MAGIC_LINK_API_URL}
            fields={fields}
            onBeforeCreate={(data: User, miscDataProps: JSONObject) => {
              if (isCaptchaEnabled) {
                const captchaToken: string | undefined = (
                  miscDataProps["captchaToken"] as string | undefined
                )
                  ?.toString()
                  .trim();

                if (!captchaToken) {
                  throw new Error(t("captcha.errorOnSignIn"));
                }

                miscDataProps["captchaToken"] = captchaToken;
                setShouldResetCaptcha(true);
              }

              askingFor.current = data.email?.toString() || "";
              return Promise.resolve(data);
            }}
            onLoadingChange={(loading: boolean) => {
              if (!isCaptchaEnabled) {
                return;
              }

              // A captcha answer works once: a new one for the next request.
              if (!loading && shouldResetCaptcha) {
                setShouldResetCaptcha(false);
                setCaptchaResetSignal((current: number) => {
                  return current + 1;
                });
              }
            }}
            onSuccess={() => {
              setSentTo(askingFor.current);
            }}
            submitButtonText={t("magicLink.submitButton")}
            formType={FormType.Create}
            maxPrimaryButtonWidth={true}
          />
        </div>
      )}
    </AuthPage>
  );
};

export default MagicLinkPage;
