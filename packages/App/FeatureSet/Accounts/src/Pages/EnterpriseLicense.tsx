import {
  ENTERPRISE_LICENSE_PAGE_DETAILS_API_URL,
  ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL,
} from "../Utils/ApiPaths";
import {
  parseLicensePageDetails,
  readLicensePageToken,
} from "../Utils/EnterpriseLicensePage";
import { isKnownEnterpriseLicensePageMessage } from "../Utils/EnterpriseLicensePageMessage";
import LicenseActivation from "../Components/EnterpriseLicense/LicenseActivation";
import LicenseInstallations from "../Components/EnterpriseLicense/LicenseInstallations";
import LicenseOverview from "../Components/EnterpriseLicense/LicenseOverview";
import MailtoSentence from "../Components/EnterpriseLicense/MailtoSentence";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import {
  ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS,
  EnterpriseLicensePageDetails,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import AuthPage, {
  AUTH_PAGE_CLASS,
  AUTH_PAGE_SUBTITLE_CLASS,
  AUTH_PAGE_TITLE_CLASS,
} from "Common/UI/Components/AuthPage/AuthPage";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Captcha from "Common/UI/Components/Captcha/Captcha";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import Fields from "Common/UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon, { IconType, ThickProp } from "Common/UI/Components/Icon/Icon";
import ProductLogo from "Common/UI/Components/ProductLogo/ProductLogo";
import { CAPTCHA_ENABLED, CAPTCHA_SITE_KEY } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import SensitiveUrlToken from "Common/UI/Utils/SensitiveUrlToken";
import React, {
  MutableRefObject,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

export const ENTERPRISE_LICENSE_PAGE_TEST_ID: string = "enterprise-license-page";
export const REQUEST_LINK_FORM_TEST_ID: string =
  "enterprise-license-request-link";
export const LINK_DID_NOT_WORK_TEST_ID: string =
  "enterprise-license-link-did-not-work";
export const LINK_SENT_TEST_ID: string = "enterprise-license-link-sent";
export const LOAD_FAILED_TEST_ID: string = "enterprise-license-load-failed";
export const LINK_NOTE_TEST_ID: string = "enterprise-license-link-note";

const EMAIL_SENTINEL: string = "__ONEUPTIME_EMAIL__";

const FLAT_KEY_OPTIONS: { keySeparator: false; nsSeparator: false } = {
  keySeparator: false,
  nsSeparator: false,
};

type PageState =
  | { kind: "loading" }
  // No link, or one that opens nothing: the reader asks for a new one.
  | { kind: "ask"; linkDidNotWork: boolean }
  | { kind: "sent"; email: string }
  | { kind: "failed"; message: string }
  | { kind: "ready"; details: EnterpriseLicensePageDetails };

/*
 * THE ENTERPRISE LICENSE PAGE (#13779), on OneUptime Cloud: where the people
 * at a customer see their license, copy or download its key, learn how to
 * apply it, make offline license tokens for installations with no internet,
 * and see which installations use it.
 *
 * It opens with the link the license email sends to each of the license's
 * contacts: /accounts/enterprise-license/<token>. The token leaves the
 * address bar before anything else on the page runs (SensitiveUrlToken), no
 * analytics runs here, and the token travels to the license server only in
 * the body of its calls. A reload keeps it, for this tab only.
 *
 * Without a working link, the page asks for an email address and emails a
 * new link to it when it is one of a license's contacts - saying the same
 * whether it is or not.
 */
const EnterpriseLicensePage: () => JSX.Element = () => {
  const { t, i18n } = useTranslation();
  const direction: "ltr" | "rtl" = i18n.dir();

  const [token, setToken] = useState<string>(() => {
    return readLicensePageToken(SensitiveUrlToken.read());
  });
  const [state, setState] = useState<PageState>(
    token ? { kind: "loading" } : { kind: "ask", linkDidNotWork: false },
  );
  const [isSending, setIsSending] = useState<boolean>(false);
  const [sendError, setSendError] = useState<string>("");
  const askingFor: MutableRefObject<string> = useRef<string>("");
  const headingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);

  const isCaptchaEnabled: boolean =
    CAPTCHA_ENABLED && Boolean(CAPTCHA_SITE_KEY);
  const [captchaResetSignal, setCaptchaResetSignal] = useState<number>(0);
  const [formKey, setFormKey] = useState<number>(0);

  const translateServerMessage: (message: string) => string = (
    message: string,
  ): string => {
    return isKnownEnterpriseLicensePageMessage(message)
      ? t(message, { ...FLAT_KEY_OPTIONS, defaultValue: message })
      : message;
  };

  // The license, read again with the page's token: quietly, once shown.
  const load: (options?: { isQuiet?: boolean }) => Promise<void> = async (options?: {
    isQuiet?: boolean;
  }): Promise<void> => {
    if (!options?.isQuiet) {
      setState({ kind: "loading" });
    }

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromURL(ENTERPRISE_LICENSE_PAGE_DETAILS_API_URL),
          data: { token: token },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        // A link that opens nothing - expired, revoked, never made - is a 404.
        if (response.statusCode === 404) {
          setState({ kind: "ask", linkDidNotWork: true });
          return;
        }

        if (!options?.isQuiet) {
          setState({
            kind: "failed",
            message: translateServerMessage(API.getFriendlyMessage(response)),
          });
        }
        return;
      }

      const details: EnterpriseLicensePageDetails | null =
        parseLicensePageDetails(response.data);

      if (!details) {
        setState({
          kind: "failed",
          message: t("enterpriseLicense.couldNotBeRead"),
        });
        return;
      }

      setState({ kind: "ready", details });
    } catch (err) {
      if (!options?.isQuiet) {
        setState({ kind: "failed", message: API.getFriendlyMessage(err) });
      }
    }
  };

  useEffect(() => {
    if (token) {
      void load();
    }
  }, []);

  useEffect(() => {
    if (state.kind === "sent") {
      headingRef.current?.focus();
    }
  }, [state.kind]);

  // A new link, to an address that is one of a license's contacts.
  const requestLink: (values: JSONObject) => Promise<void> = async (
    values: JSONObject,
  ): Promise<void> => {
    if (isSending) {
      return;
    }

    const email: string = String(values["email"] || "").trim();
    const captchaToken: string = String(values["captchaToken"] || "").trim();

    if (isCaptchaEnabled && !captchaToken) {
      setSendError(t("captcha.errorOnSignIn"));
      return;
    }

    askingFor.current = email;
    setIsSending(true);
    setSendError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromURL(ENTERPRISE_LICENSE_PAGE_REQUEST_LINK_API_URL),
          data: {
            email: email,
            ...(isCaptchaEnabled ? { captchaToken: captchaToken } : {}),
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setSendError(translateServerMessage(API.getFriendlyMessage(response)));
        return;
      }

      setState({ kind: "sent", email: askingFor.current });
    } catch (err) {
      setSendError(API.getFriendlyMessage(err));
    } finally {
      setIsSending(false);

      // A captcha answer works once: a new one for the next request.
      if (isCaptchaEnabled) {
        setCaptchaResetSignal((current: number): number => {
          return current + 1;
        });
      }
    }
  };

  const requestFields: Fields<JSONObject> = useMemo((): Fields<JSONObject> => {
    const fields: Fields<JSONObject> = [
      {
        field: { email: true },
        title: t("common.email"),
        fieldType: FormFieldSchemaType.Email,
        placeholder: "jeff@example.com",
        required: true,
        disableSpellCheck: true,
        dataTestId: "email",
      },
    ];

    if (isCaptchaEnabled) {
      fields.push({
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
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ) => {
          return (
            <Captcha
              siteKey={CAPTCHA_SITE_KEY}
              resetSignal={captchaResetSignal}
              error={customProps.error}
              onTokenChange={(captcha: string) => {
                customProps.onChange?.(captcha);
              }}
              onBlur={customProps.onBlur}
            />
          );
        },
      });
    }

    return fields;
  }, [t, isCaptchaEnabled, captchaResetSignal]);

  // Forgets the link this tab opened, and asks for a new one.
  const askForNewLink: () => void = (): void => {
    SensitiveUrlToken.clear();
    setToken("");
    setSendError("");
    setState({ kind: "ask", linkDidNotWork: false });
  };

  if (state.kind === "loading") {
    return <AuthPageSkeleton fields={2} />;
  }

  if (state.kind === "sent") {
    const parts: Array<string> = t("enterpriseLicense.linkSent", {
      email: EMAIL_SENTINEL,
      days: ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS,
    }).split(EMAIL_SENTINEL);

    return (
      <AuthPage logo={<ProductLogo />} cardClassName="text-center">
        <div
          className="space-y-4 text-center text-sm text-gray-600"
          data-testid={LINK_SENT_TEST_ID}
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
            {t("enterpriseLicense.linkSentTitle")}
          </h1>
          <p className="break-words leading-6">
            {parts.length === 2 ? (
              <>
                {parts[0]}
                <strong className="font-semibold text-gray-900 [overflow-wrap:anywhere]">
                  <bdi>{state.email}</bdi>
                </strong>
                {parts[1]}
              </>
            ) : (
              t("enterpriseLicense.linkSent", {
                email: state.email,
                days: ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS,
              })
            )}
          </p>
          <p className="text-gray-500">{t("enterpriseLicense.notReceived")}</p>
          <Button
            title={t("enterpriseLicense.sendAnotherLink")}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId="enterprise-license-send-another"
            style={{ width: "100%", marginInlineStart: "0px" }}
            onClick={() => {
              setFormKey(formKey + 1);
              setState({ kind: "ask", linkDidNotWork: false });
            }}
          />
        </div>
      </AuthPage>
    );
  }

  if (state.kind === "ask") {
    return (
      <AuthPage
        logo={<ProductLogo />}
        title={t("enterpriseLicense.title")}
        subtitle={t("enterpriseLicense.askSubtitle")}
        beforeCard={
          state.linkDidNotWork ? (
            <div
              className="mb-4 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-800"
              data-testid={LINK_DID_NOT_WORK_TEST_ID}
              role="status"
            >
              {t("enterpriseLicense.linkDidNotWork")}
            </div>
          ) : undefined
        }
        footerTestId="enterprise-license-ask-footer"
        footer={
          <MailtoSentence sentence="enterpriseLicense.askFooter" />
        }
      >
        <div data-testid={REQUEST_LINK_FORM_TEST_ID}>
          <BasicForm
            key={formKey}
            id="enterprise-license-request-link-form"
            name="License Page Link"
            fields={requestFields}
            initialValues={{}}
            isLoading={isSending}
            error={sendError || undefined}
            maxPrimaryButtonWidth={true}
            submitButtonText={t("enterpriseLicense.requestLinkButton")}
            onSubmit={(values: FormValues<JSONObject>) => {
              void requestLink(values as JSONObject);
            }}
            footer={<></>}
          />
        </div>
      </AuthPage>
    );
  }

  if (state.kind === "failed") {
    return (
      <AuthPage
        logo={<ProductLogo />}
        title={t("enterpriseLicense.title")}
      >
        <div data-testid={LOAD_FAILED_TEST_ID}>
          <p className="text-sm font-medium text-gray-900">
            {t("enterpriseLicense.couldNotLoad")}
          </p>
          <p className="mt-2 text-sm text-gray-600">
            <ErrorInSentence message={state.message} showWhereToLook={true} />
          </p>
          <div className="mt-6 flex justify-end">
            <Button
              title={t("enterpriseLicense.tryAgain")}
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.NORMAL}
              dataTestId="enterprise-license-try-again"
              onClick={() => {
                void load();
              }}
            />
          </div>
        </div>
      </AuthPage>
    );
  }

  const details: EnterpriseLicensePageDetails = state.details;
  const now: Date = OneUptimeDate.getCurrentDate();
  const linkParts: Array<string> = t("enterpriseLicense.linkNote", {
    email: EMAIL_SENTINEL,
    date: OneUptimeDate.getDateAsLocalFormattedString(
      details.linkExpiresAt,
      true,
    ),
  }).split(EMAIL_SENTINEL);

  return (
    <div
      className={AUTH_PAGE_CLASS}
      dir={direction}
      data-testid={ENTERPRISE_LICENSE_PAGE_TEST_ID}
    >
      <div className="mx-auto w-full max-w-3xl">
        <ProductLogo />
        <h1 className={AUTH_PAGE_TITLE_CLASS}>{t("enterpriseLicense.title")}</h1>
        <p className={AUTH_PAGE_SUBTITLE_CLASS}>
          <bdi>{details.companyName}</bdi>
        </p>

        <div className="mt-6 space-y-6 sm:mt-8">
          <LicenseOverview details={details} token={token} now={now} />
          <LicenseActivation
            details={details}
            token={token}
            onOfflineTokenIssued={() => {
              void load({ isQuiet: true });
            }}
          />
          <LicenseInstallations details={details} />
        </div>

        <p
          className="mt-6 text-balance text-center text-sm text-gray-500"
          data-testid={LINK_NOTE_TEST_ID}
        >
          {linkParts.length === 2 ? (
            <>
              {linkParts[0]}
              <bdi className="[overflow-wrap:anywhere]">
                {details.viewerEmail}
              </bdi>
              {linkParts[1]}
            </>
          ) : (
            t("enterpriseLicense.linkNote", {
              email: details.viewerEmail,
              date: OneUptimeDate.getDateAsLocalFormattedString(
                details.linkExpiresAt,
                true,
              ),
            })
          )}{" "}
          <Button
            title={t("enterpriseLicense.getNewLink")}
            isTitleTranslated={true}
            buttonStyle={ButtonStyleType.LINK}
            buttonSize={ButtonSize.ExtraSmall}
            dataTestId="enterprise-license-new-link"
            onClick={askForNewLink}
          />
        </p>
      </div>
    </div>
  );
};

export default EnterpriseLicensePage;
