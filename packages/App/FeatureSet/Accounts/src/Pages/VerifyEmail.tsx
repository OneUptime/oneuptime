import { VERIFY_EMAIL_API_URL } from "../Utils/ApiPaths";
import { readSignInMethods } from "../Utils/SignInMethods";
import ResendVerificationEmail from "../Components/ResendVerificationEmail/ResendVerificationEmail";
import { MAGIC_LINK_ROUTE } from "Common/Types/Accounts/MagicLink";
import { SIGN_UP_PASSWORD_WRONG_MESSAGE } from "Common/Types/Accounts/SignInMessages";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SignInMethods } from "Common/Types/SSO/SignInMethods";
import { AUTH_PAGE_LINK_CLASS } from "Common/UI/Components/AuthPage/AuthPage";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorExplanation, {
  isUnexplainedErrorMessage,
} from "Common/UI/Components/ErrorMessage/ErrorExplanation";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon, { IconType, ThickProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import PageLoader from "Common/UI/Components/Loader/PageLoader";
import ProductLogo from "Common/UI/Components/ProductLogo/ProductLogo";
import API from "Common/UI/Utils/API/API";
import ModelAPI, {
  ModelAPIHttpResponse,
} from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import SensitiveUrlToken from "Common/UI/Utils/SensitiveUrlToken";
import EmailVerificationToken from "Common/Models/DatabaseModels/EmailVerificationToken";
import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

/*
 * What opening the link did. By itself a link verifies no account whose
 * password nobody has signed in with: anyone can sign up with somebody
 * else's address, and OneUptime then emails that address a link, so the
 * password may not be its reader's. The browser that signed up shows that it
 * is, without a question; anywhere else the page asks for it, or goes on
 * without it.
 */
enum LinkOutcome {
  Verified = "Verified",
  // The link moved its account to a new address rather than verifying one.
  EmailChanged = "EmailChanged",
  // Verified without the password chosen at sign-up, which is gone.
  PasswordRemoved = "PasswordRemoved",
  // Nothing yet: the page asks for the password chosen at sign-up.
  PasswordNeeded = "PasswordNeeded",
  // Nothing yet: a new address waits for who is signed in to the account.
  SignInNeeded = "SignInNeeded",
}

const readOutcome: (miscData: JSONObject | undefined) => LinkOutcome = (
  miscData: JSONObject | undefined,
): LinkOutcome => {
  const outcomes: Array<[string, LinkOutcome]> = [
    ["passwordRequired", LinkOutcome.PasswordNeeded],
    ["signInRequired", LinkOutcome.SignInNeeded],
    ["passwordRemoved", LinkOutcome.PasswordRemoved],
    ["emailChanged", LinkOutcome.EmailChanged],
  ];
  const named: [string, LinkOutcome] | undefined = outcomes.find(
    ([name]: [string, LinkOutcome]): boolean => {
      return miscData?.[name] === true;
    },
  );

  return named ? named[1] : LinkOutcome.Verified;
};

// Whether the server turned the link itself down, which only a new link fixes.
const isLinkRefusal: (error: unknown) => boolean = (
  error: unknown,
): boolean => {
  return (
    error instanceof HTTPErrorResponse &&
    error.statusCode >= 400 &&
    error.statusCode < 500 &&
    // Too many tries in a row say nothing about this link.
    error.statusCode !== 429 &&
    error.statedMessage !== SIGN_UP_PASSWORD_WRONG_MESSAGE
  );
};

const BUTTON_LINK_CLASS: string =
  "inline-flex w-full cursor-pointer justify-center rounded-md bg-indigo-600 px-4 py-2 text-sm font-semibold text-white shadow-sm hover:bg-indigo-700 sm:w-auto";

const VerifyEmail: () => JSX.Element = () => {
  const { t, i18n } = useTranslation();
  const apiUrl: URL = VERIFY_EMAIL_API_URL;
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);

  /*
   * Whether the server turned THIS LINK down (a 4xx: expired, unknown,
   * malformed) as opposed to not answering properly (a 5xx, a network error).
   * The first is fixed by a new link, the second by trying the same one
   * again, and the page offers exactly that.
   */
  const [hasLinkProblem, setHasLinkProblem] = useState<boolean>(false);

  /*
   * The token this page was opened with. Kept past the failed attempt
   * because a rejected link is still a credential for asking for a new one:
   * the server mails the address the account already holds, and only when it
   * is the one this token was sent to.
   */
  const [linkToken, setLinkToken] = useState<string>("");

  const [outcome, setOutcome] = useState<LinkOutcome>(LinkOutcome.Verified);

  // While the page asks for the password: an answer on its way, and why the last one failed.
  const [isAnswering, setIsAnswering] = useState<boolean>(false);
  const [answerError, setAnswerError] = useState<string>("");

  // How the server signs people in, read once the password is gone.
  const [signInMethods, setSignInMethods] = useState<SignInMethods | null>(
    null,
  );

  /*
   * The address verified by this link (or passed via ?email=), carried to
   * /accounts/login?email=... so the person does not have to retype it.
   */
  const [verifiedEmail, setVerifiedEmail] = useState<string>(() => {
    return Navigation.getQueryStringByName("email")?.trim() || "";
  });

  const successHeadingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);

  const shouldFocusSuccessHeading: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  /*
   * Posts the link's token, with what its reader gave beside it: the
   * password chosen at sign-up, or that they go on without it.
   */
  type PostLinkFunction = (token: string, given: JSONObject) => Promise<void>;

  const postLink: PostLinkFunction = async (
    token: string,
    given: JSONObject,
  ): Promise<void> => {
    // strip data.
    const emailverificationToken: EmailVerificationToken =
      new EmailVerificationToken();
    emailverificationToken.token = new ObjectID(token);

    const response: ModelAPIHttpResponse<EmailVerificationToken> =
      await ModelAPI.createOrUpdate<EmailVerificationToken>({
        model: emailverificationToken,
        modelType: EmailVerificationToken,
        formType: FormType.Create,
        miscDataProps: given,
        requestOptions: {
          overrideRequestUrl: apiUrl,
        },
      });

    const linkOutcome: LinkOutcome = readOutcome(response.miscData);

    if (linkOutcome === LinkOutcome.PasswordRemoved) {
      setSignInMethods(await readSignInMethods());
    }

    const emailFromResponse: unknown = response.miscData?.["email"];

    if (typeof emailFromResponse === "string" && emailFromResponse.trim()) {
      setVerifiedEmail(emailFromResponse.trim());
    }

    setOutcome(linkOutcome);

    if (
      linkOutcome !== LinkOutcome.PasswordNeeded &&
      linkOutcome !== LinkOutcome.SignInNeeded
    ) {
      // Verified; the token is spent and must not outlive the page.
      SensitiveUrlToken.clear();
    }
  };

  const init: PromiseVoidFunction = async (): Promise<void> => {
    // Ping an API here.
    setError("");
    setHasLinkProblem(false);
    setIsLoading(true);

    /*
     * Not a route param: the head bootstrap moves the token out of the path
     * before any third-party tag can report the URL. See
     * Common/UI/Utils/SensitiveUrlToken. Read once, before anything below can
     * clear it.
     */
    const token: string = SensitiveUrlToken.read();
    setLinkToken(token);

    try {
      await postLink(token, {});
    } catch (err) {
      setHasLinkProblem(isLinkRefusal(err));
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  // What the reader gave where the page asked for the password.
  type AnswerFunction = (given: JSONObject) => Promise<void>;

  const answer: AnswerFunction = async (given: JSONObject): Promise<void> => {
    setAnswerError("");
    setIsAnswering(true);
    shouldFocusSuccessHeading.current = true;

    try {
      await postLink(linkToken, given);
    } catch (err) {
      const message: string = API.getFriendlyMessage(err);

      if (isLinkRefusal(err)) {
        setHasLinkProblem(true);
        setError(message);
      } else {
        setAnswerError(
          message === SIGN_UP_PASSWORD_WRONG_MESSAGE
            ? t("verifyEmail.wrongPassword")
            : message,
        );
      }
    }

    setIsAnswering(false);
  };

  type RunInitFunction = () => void;

  const runInit: RunInitFunction = (): void => {
    init().catch((err: Error) => {
      // Never "TypeError: ...": what happened and what to do (#6836).
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    });
  };

  useEffect(() => {
    runInit();
  }, []);

  /*
   * Asking for a new link found the account already verified -- another tab,
   * or a mail scanner that followed an earlier link -- or the password was
   * right, so this page switches to the success view. Focus follows, or a
   * screen reader user is left on a button that no longer exists.
   */
  useEffect(() => {
    if (error || !shouldFocusSuccessHeading.current) {
      return;
    }

    shouldFocusSuccessHeading.current = false;
    successHeadingRef.current?.focus();
  }, [error, outcome]);

  if (isLoading) {
    return <PageLoader isVisible={true} />;
  }

  /*
   * Only a well-formed token is offered as a credential: anything else could
   * never be a verification token the server issued, and a button that can
   * only fail is worse than the plain "sign in to get a new link" advice.
   */
  const canRequestNewLink: boolean =
    hasLinkProblem && ObjectID.isValidUUID(linkToken);

  const loginRoute: Route = verifiedEmail
    ? new Route(`/accounts/login?email=${encodeURIComponent(verifiedEmail)}`)
    : new Route("/accounts/login");

  // An account with no password left is given a new one, where the server takes passwords.
  const shouldChoosePassword: boolean =
    outcome === LinkOutcome.PasswordRemoved && !signInMethods?.isSsoRequired;

  type GetSuccessDescriptionFunction = () => string;

  const getSuccessDescription: GetSuccessDescriptionFunction = (): string => {
    if (outcome === LinkOutcome.EmailChanged) {
      return t("verifyEmail.emailChangedDescription");
    }

    return outcome === LinkOutcome.PasswordRemoved
      ? t("verifyEmail.passwordRemovedDescription")
      : t("verifyEmail.successDescription");
  };

  const isPasswordNeeded: boolean =
    !error && outcome === LinkOutcome.PasswordNeeded;
  const isSignInNeeded: boolean =
    !error && outcome === LinkOutcome.SignInNeeded;

  return (
    <div className="flex w-full flex-col justify-center py-8 px-4 sm:py-12 sm:px-6 lg:px-8">
      <div className="mx-auto w-full max-w-md">
        <div className="mb-8 text-center sm:mb-10">
          <ProductLogo />
        </div>

        <div
          className="rounded-xl bg-white px-6 py-8 shadow-sm ring-1 ring-gray-100 sm:px-10 sm:py-10"
          dir={i18n.dir()}
        >
          {isPasswordNeeded && (
            <div data-testid="verify-email-password">
              <h1 className="text-center text-xl font-semibold tracking-tight text-gray-900 sm:text-2xl">
                {t("verifyEmail.passwordTitle")}
              </h1>
              <p className="mt-3 mb-6 break-words text-center text-sm leading-relaxed text-gray-600 sm:text-base">
                {t("verifyEmail.passwordDescription", { email: verifiedEmail })}
              </p>
              <BasicForm
                id="verify-email-password-form"
                name="Verify Email"
                initialValues={{ password: "" }}
                fields={[
                  {
                    field: { password: true },
                    title: t("common.password"),
                    fieldType: FormFieldSchemaType.Password,
                    required: true,
                    autoComplete: "current-password",
                    isOwnCredential: true,
                    showPasswordToggle: true,
                    disableSpellCheck: true,
                    dataTestId: "password",
                    ownsServerError: (message: string): boolean => {
                      return message === t("verifyEmail.wrongPassword");
                    },
                  },
                ]}
                submitButtonText={t("verifyEmail.passwordButton")}
                maxPrimaryButtonWidth={true}
                isLoading={isAnswering}
                error={answerError}
                onSubmit={(values: JSONObject) => {
                  void answer({ password: String(values["password"] || "") });
                }}
                footer={<></>}
              />
              <div className="mt-6 border-t border-gray-200 pt-6">
                <p className="mb-4 text-sm leading-relaxed text-gray-600">
                  {t("verifyEmail.withoutPasswordDescription")}
                </p>
                <Button
                  title={t("verifyEmail.withoutPasswordButton")}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.NORMAL}
                  disabled={isAnswering}
                  dataTestId="verify-email-without-password"
                  className="w-full justify-center"
                  style={{ width: "100%", marginInlineStart: "0px" }}
                  onClick={() => {
                    void answer({ withoutPassword: true });
                  }}
                />
              </div>
            </div>
          )}

          {isSignInNeeded && (
            <div className="text-center" data-testid="verify-email-sign-in">
              <h1 className="text-xl font-semibold tracking-tight text-gray-900 sm:text-2xl">
                {t("verifyEmail.signInNeededTitle")}
              </h1>
              <p className="mt-3 break-words text-sm leading-relaxed text-gray-600 sm:text-base">
                {t("verifyEmail.signInNeededDescription", {
                  email: verifiedEmail,
                })}
              </p>
              <div className="mt-6">
                {/* The account still has its old address: none is filled in. */}
                <Link
                  to={new Route("/accounts/login")}
                  className={BUTTON_LINK_CLASS}
                >
                  {t("resetPassword.signInButton")}
                </Link>
              </div>
              <p className="mt-6 text-sm leading-relaxed text-gray-500">
                {t("verifyEmail.signInNeededNotYours")}
              </p>
            </div>
          )}

          {!error && !isPasswordNeeded && !isSignInNeeded && (
            <div className="text-center" data-testid="verify-email-success">
              <div className="mb-6 flex justify-center">
                <div className="flex h-20 w-20 items-center justify-center rounded-full bg-green-100 ring-8 ring-green-50">
                  <Icon
                    icon={IconProp.Check}
                    type={IconType.Success}
                    thick={ThickProp.Thick}
                    className="h-10 w-10"
                  />
                </div>
              </div>
              <h1
                ref={successHeadingRef}
                tabIndex={-1}
                className="text-xl font-semibold tracking-tight text-gray-900 focus:outline-none sm:text-2xl"
              >
                {outcome === LinkOutcome.EmailChanged
                  ? t("verifyEmail.emailChangedTitle")
                  : t("verifyEmail.successTitle")}
              </h1>
              <p className="mt-3 px-2 text-sm leading-relaxed text-gray-600 sm:px-0 sm:text-base">
                {getSuccessDescription()}
              </p>
              {/*
               * Verifying signs nobody in -- the link is a bearer secret sat
               * in an inbox, and mail scanners follow links -- so the next
               * step for a new account is always the sign-in page.
               */}
              <div className="mt-6">
                {shouldChoosePassword ? (
                  <Link
                    to={new Route("/accounts/forgot-password")}
                    className={BUTTON_LINK_CLASS}
                  >
                    {t("verifyEmail.choosePasswordButton")}
                  </Link>
                ) : (
                  <Link to={loginRoute} className={BUTTON_LINK_CLASS}>
                    {t("verifyEmail.continueToSignIn")}
                  </Link>
                )}
              </div>
              {shouldChoosePassword &&
                signInMethods?.isMagicLinkLoginEnabled && (
                  <p className="mt-4 text-sm">
                    <Link
                      to={new Route(`/accounts/${MAGIC_LINK_ROUTE}`)}
                      className={AUTH_PAGE_LINK_CLASS}
                    >
                      {t("login.emailSignInLink")}
                    </Link>
                  </p>
                )}
            </div>
          )}

          {error && (
            <div className="text-center" data-testid="verify-email-error">
              {canRequestNewLink && (
                <>
                  <div className="mb-6 flex justify-center">
                    <div className="flex h-20 w-20 items-center justify-center rounded-full bg-amber-100 ring-8 ring-amber-50">
                      <Icon
                        icon={IconProp.Clock}
                        type={IconType.Warning}
                        thick={ThickProp.Thick}
                        className="h-10 w-10"
                      />
                    </div>
                  </div>
                  <h1 className="text-xl font-semibold tracking-tight text-gray-900 sm:text-2xl">
                    {t("verifyEmail.linkInvalidTitle")}
                  </h1>
                  {/*
                   * Not the server's message: that one tells people to sign
                   * in for a new link, and the button below is the easier
                   * way to get one.
                   */}
                  <p className="mt-3 px-2 text-sm leading-relaxed text-gray-600 sm:px-0 sm:text-base">
                    {t("verifyEmail.requestNewLinkDescription")}
                  </p>
                  <ResendVerificationEmail
                    className="mt-6"
                    credential={{ verificationToken: linkToken }}
                    onAlreadyVerified={() => {
                      // Nothing left for this token to do.
                      SensitiveUrlToken.clear();
                      shouldFocusSuccessHeading.current = true;
                      setOutcome(LinkOutcome.Verified);
                      setHasLinkProblem(false);
                      setError("");
                    }}
                  />
                </>
              )}

              {!canRequestNewLink && (
                <>
                  <div className="mb-6 flex justify-center">
                    <div className="flex h-20 w-20 items-center justify-center rounded-full bg-red-100 ring-8 ring-red-50">
                      <Icon
                        icon={IconProp.Close}
                        type={IconType.Danger}
                        thick={ThickProp.Thick}
                        className="h-10 w-10"
                      />
                    </div>
                  </div>
                  <h1 className="text-xl font-semibold tracking-tight text-gray-900 sm:text-2xl">
                    {hasLinkProblem
                      ? t("verifyEmail.linkInvalidTitle")
                      : t("verifyEmail.errorTitle")}
                  </h1>
                  <p className="mt-3 px-2 text-sm leading-relaxed text-gray-600 sm:px-0 sm:text-base">
                    {isUnexplainedErrorMessage(error) ? (
                      <ErrorExplanation message={error} hideWhatFailed={true} />
                    ) : (
                      error
                    )}
                  </p>
                  {/*
                   * The server did not answer properly, which says nothing
                   * about the link -- the same link may well work a moment
                   * from now.
                   */}
                  {!hasLinkProblem && (
                    <div className="mt-6">
                      <Button
                        buttonStyle={ButtonStyleType.PRIMARY}
                        title={t("verifyEmail.tryAgain")}
                        isTitleTranslated={true}
                        dataTestId="verify-email-try-again"
                        className="w-full justify-center"
                        style={{ width: "100%", marginInlineStart: "0px" }}
                        onClick={() => {
                          runInit();
                        }}
                      />
                    </div>
                  )}
                </>
              )}
            </div>
          )}
        </div>

        {/*
         * "Already verified your email? Sign in.": an earlier click on the
         * same link may well have verified it. It read "Return to sign in?
         * Sign in." once the page said Sign in for Login.
         */}
        {error && (
          <div className="mt-6 text-center sm:mt-8">
            <p className="text-sm text-gray-500 sm:text-base">
              {t("verifyEmail.alreadyVerifiedPrompt")}{" "}
              <Link
                to={loginRoute}
                className="cursor-pointer font-medium text-indigo-500 hover:text-indigo-700"
              >
                {t("verifyEmail.loginLink")}
              </Link>
            </p>
          </div>
        )}
      </div>
    </div>
  );
};

export default VerifyEmail;
