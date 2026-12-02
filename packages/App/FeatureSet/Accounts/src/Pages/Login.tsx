import {
  LOGIN_API_URL,
  MAGIC_LINK_LOGIN_API_URL,
  PASSKEY_LOGIN_API_URL,
  PASSKEY_LOGIN_OPTIONS_API_URL,
  VERIFY_TOTP_AUTH_API_URL,
  VERIFY_TOTP_ENROLMENT_API_URL,
  VERIFY_BACKUP_CODE_API_URL,
  GENERATE_BACKUP_CODES_API_URL,
  GENERATE_WEBAUTHN_AUTH_OPTIONS_API_URL,
  VERIFY_WEBAUTHN_AUTH_API_URL,
  SECURITY_KEY_ENROLMENT_OPTIONS_API_URL,
  VERIFY_SECURITY_KEY_ENROLMENT_API_URL,
} from "../Utils/ApiPaths";
import {
  getSecondStepEnrolmentChoices,
  SecondStepEnrolmentChoice,
} from "Common/Types/Accounts/SecondStepEnrolment";
import CardSelect from "Common/UI/Components/CardSelect/CardSelect";
import AuthPageSkeleton from "Common/UI/Components/AuthPage/AuthPageSkeleton";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import ModelForm, {
  FormType,
  ModelField,
} from "Common/UI/Components/Forms/ModelForm";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Link from "Common/UI/Components/Link/Link";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
// A file of its own: drawn only while the server asks for a captcha.
import Captcha from "Common/UI/Components/Captcha/LazyCaptcha";
import {
  DASHBOARD_URL,
  CAPTCHA_ENABLED,
  CAPTCHA_SITE_KEY,
  GoogleSignInClientId,
  MicrosoftSignInClientId,
} from "Common/UI/Config";
import GoogleSignInButton from "../Components/GoogleSignInButton/GoogleSignInButton";
import MicrosoftSignInButton from "../Components/MicrosoftSignInButton/MicrosoftSignInButton";
import MoreWaysToSignIn, {
  MORE_WAYS_TO_SIGN_IN_OPTIONS_ID,
  readMoreWaysToSignInOpen,
  rememberMoreWaysToSignInOpen,
} from "../Components/MoreWaysToSignIn/MoreWaysToSignIn";
import ProductLogo from "Common/UI/Components/ProductLogo/ProductLogo";
import { isProductRenamed } from "Common/UI/Utils/ProductBranding";
import EditionLabel from "Common/UI/Components/EditionLabel/EditionLabel";
import UiAnalytics from "Common/UI/Utils/Analytics";
import LoginUtil from "Common/UI/Utils/Login";
import LocalStorage from "Common/UI/Utils/LocalStorage";
import UserTotpAuth from "Common/Models/DatabaseModels/UserTotpAuth";
import UserWebAuthn from "Common/Models/DatabaseModels/UserWebAuthn";
import Navigation from "Common/UI/Utils/Navigation";
import UserUtil from "Common/UI/Utils/User";
import User from "Common/Models/DatabaseModels/User";
import React, { ComponentType, lazy, Suspense } from "react";
import { useTranslation } from "react-i18next";
import useAsyncEffect from "use-async-effect";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
// A file of its own: drawn only on the second-step verification/enrolment screen.
import OtpCodeInput from "Common/UI/Components/OtpCodeInput/LazyOtpCodeInput";
import Clipboard from "Common/UI/Utils/Clipboard";
import useClipboardCopy, {
  ClipboardCopy,
} from "Common/UI/Utils/UseClipboardCopy";
import API from "Common/UI/Utils/API/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import WebAuthn from "Common/UI/Utils/WebAuthn";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import LabelledDivider from "Common/UI/Components/Divider/LabelledDivider";
import SignInOptionLink from "Common/UI/Components/SignInOption/SignInOptionLink";
import SignInOptionLabel from "Common/UI/Components/SignInOption/SignInOptionLabel";
import {
  getSignInOptionClassName,
  SIGN_IN_OPTION_ICON_CLASS,
  SignInOptionState,
} from "Common/UI/Components/SignInOption/SignInOptionStyle";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import ComponentLoader from "Common/UI/Components/ComponentLoader/ComponentLoader";
// A file of its own: drawn only during forced two-factor enrolment.
import AuthenticatorAppSetupCode from "Common/UI/Components/AuthenticatorAppSetupCode/LazyAuthenticatorAppSetupCode";
import { SSO_REQUIRED_SIGN_IN_MESSAGE } from "Common/Types/SSO/SignInMethods";
import {
  MAGIC_LINK_ROUTE,
  MAGIC_LINK_TOKEN_FIELD,
} from "Common/Types/Accounts/MagicLink";
import SensitiveUrlToken from "Common/UI/Utils/SensitiveUrlToken";
// Type-only on purpose: the page itself is loaded by the import() below.
import type { ComponentProps as LoginWithSsoPageProps } from "./LoginWithSSO";
import SessionEndedNotice from "../Components/SessionEndedNotice/SessionEndedNotice";
import { SignInMethodsRead, useSignInMethods } from "../Utils/SignInMethods";

/*
 * The single sign-on page, drawn in this page's place while the server
 * requires SSO. It loads then, with the providers it offers and their
 * models, rather than with every sign-in page: a provider's model names the
 * domains it serves, and those are no part of a password sign-in
 * (packages/Common/Scripts/first-load-budgets.js).
 */
const LoginWithSsoPage: React.LazyExoticComponent<
  ComponentType<LoginWithSsoPageProps>
> = lazy(() => {
  return import("./LoginWithSSO");
});

/*
 * The misc bag travels on the wire under `_miscData` — the key
 * Response.sendEntityResponse sets. ModelAPI renames it to `miscData` while
 * parsing a response, but the two factor verify calls below post through API
 * directly and bypass that rename, so they read the wire key themselves.
 */
type GetMiscDataFunction = (response: HTTPResponse<JSONObject>) => JSONObject;

const getMiscData: GetMiscDataFunction = (
  response: HTTPResponse<JSONObject>,
): JSONObject => {
  return ((response.data as JSONObject)["_miscData"] as JSONObject) || {};
};

/*
 * How long "Skip for now" means. A week: long enough that the prompt is not a
 * daily toll, short enough that an account with no way back in is reminded
 * again before the phone it depends on is lost.
 */
const BACKUP_CODE_OFFER_SNOOZE_MILLISECONDS: number = 7 * 24 * 60 * 60 * 1000;

const BACKUP_CODE_OFFER_SKIPPED_KEY: string = "backup-code-offer-skipped-at";

type PasskeyStage = "idle" | "preparing" | "prompt" | "verifying";

/*
 * What the passkey option says, and what the status line under it says, at
 * each stage of an attempt. Only the device prompt has a line of its own; at
 * the other stages the status line repeats the option, for screen readers.
 */
const PASSKEY_STAGE_TEXT: Record<
  Exclude<PasskeyStage, "idle">,
  { option: string; status: string }
> = {
  preparing: {
    option: "login.passkey.preparing",
    status: "login.passkey.preparing",
  },
  prompt: {
    option: "login.passkey.waiting",
    status: "login.passkey.waitingDescription",
  },
  verifying: {
    option: "login.passkey.verifying",
    status: "login.passkey.verifying",
  },
};

/*
 * What an attempt that did not start, or did not sign in, says under the
 * option. Kept as its translation key, not its words, so the notice follows
 * the footer's language switcher like the rest of the page.
 */
type PasskeyNotice =
  | "login.passkey.notCompleted"
  | "login.passkey.cancelled"
  | "login.passkey.unsupported"
  | "login.passkey.insecure";

// The focus ring of the page's link-weight controls: Cancel and "New to passkeys?".
const QUIET_CONTROL_FOCUS: string =
  "rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

/*
 * The backup codes' one action (Continue to Dashboard, Generate Backup
 * Codes): as wide as the card and flush with what is above it, as every
 * other step of signing in draws its button (BasicForm's
 * maxPrimaryButtonWidth). Button keeps a dialog footer's start margin and
 * its own width from md up otherwise, which set it 12px in from the codes
 * and the checkbox above it.
 */
const BACKUP_CODES_ACTION_STYLE: React.CSSProperties = {
  marginInlineStart: "0px",
  width: "100%",
};

interface PasskeyAttempt {
  controller: AbortController;
  canCancel: boolean;
}

export interface ComponentProps {
  /*
   * The master admins' way in, /accounts/admin-login. While the whole server
   * requires single sign-on the sign-in page offers only SSO, and the server
   * signs nobody else in with a password (SsoRequiredSignIn); this page is
   * then the password form alone, said to be theirs, so a master admin can
   * always get in - to turn the requirement off when an identity provider
   * stops working, say. The Admin Dashboard sends a signed-out visitor here,
   * and its Require SSO card names the address. While SSO is not required
   * it is the sign-in page as everyone sees it.
   */
  isMasterAdminSignIn?: boolean | undefined;

  /*
   * The page a sign-in link opens, /accounts/magic-link-login
   * (Common/Types/Accounts/MagicLink): in
   * place of the password form, one button that signs in with the link. The
   * rest of the page is the sign-in page's own - the two factor challenge,
   * a forced enrolment and the backup codes - so a sign-in begun with a
   * link finishes exactly as one begun with a password, its steps sending
   * the link's token again where a password sign-in sends the password.
   */
  isMagicLinkSignIn?: boolean | undefined;
}

export const MAGIC_LINK_SIGN_IN_OPTION_TEST_ID: string = "magic-link-login";
export const MAGIC_LINK_SIGN_IN_BUTTON_TEST_ID: string =
  "magic-link-login-submit";
export const MAGIC_LINK_SIGN_IN_ERROR_TEST_ID: string =
  "magic-link-login-error";
export const MAGIC_LINK_NEW_LINK_TEST_ID: string = "magic-link-login-new-link";

const LoginPage: (props: ComponentProps) => JSX.Element = (
  props: ComponentProps,
) => {
  const { t } = useTranslation();
  const apiUrl: URL = LOGIN_API_URL;

  /*
   * Whether the whole server requires single sign-on: the page then offers
   * nothing but SSO (LoginWithSSO, drawn in its place), except at the master
   * admins' address. Read before anything is drawn - the password form never
   * shows only to be taken away.
   */
  const signInMethodsRead: SignInMethodsRead = useSignInMethods();
  const isSsoRequired: boolean = Boolean(
    signInMethodsRead.signInMethods?.isSsoRequired,
  );

  // The password form alone, for master admins, while SSO is required.
  const isMasterAdminPasswordPage: boolean =
    Boolean(props.isMasterAdminSignIn) && isSsoRequired;

  /*
   * Whether this server takes sign-in links (Common/Types/Accounts/
   * MagicLink): the sign-in page offers "Email me a sign-in link" only when
   * the server said so. Not on the master admins' page, which is the
   * password form alone.
   */
  const isMagicLinkLoginOffered: boolean =
    Boolean(signInMethodsRead.signInMethods?.isMagicLinkLoginEnabled) &&
    !isMasterAdminPasswordPage;

  /*
   * Google and Microsoft, where this server offers them: shown under the
   * password form, not folded. Not on the master admins' page, where the
   * server requires SSO and they sign nobody in.
   */
  const isGoogleSignInOffered: boolean =
    Boolean(GoogleSignInClientId) && !isMasterAdminPasswordPage;
  const isMicrosoftSignInOffered: boolean =
    Boolean(MicrosoftSignInClientId) && !isMasterAdminPasswordPage;
  const hasProviderSignIn: boolean =
    isGoogleSignInOffered || isMicrosoftSignInOffered;

  /*
   * Whether "More ways to sign in" is open: single sign-on, a sign-in link
   * and a passkey (MoreWaysToSignIn). Folded unless this browser left it
   * open.
   */
  const [isMoreWaysOpen, setIsMoreWaysOpen] = React.useState<boolean>(
    readMoreWaysToSignInOpen,
  );

  const toggleMoreWays: (isOpen: boolean) => void = (isOpen: boolean): void => {
    setIsMoreWaysOpen(isOpen);
    rememberMoreWaysToSignInOpen(isOpen);
  };

  /*
   * On the page a sign-in link opens: the link's token, read once - "" when
   * the tab has none, or once the server has refused it. By the time the
   * page draws, it is out of the address bar (SensitiveUrlToken).
   */
  const [magicLinkToken, setMagicLinkToken] = React.useState<string>(
    (): string => {
      return props.isMagicLinkSignIn ? SensitiveUrlToken.read() : "";
    },
  );
  const [isMagicLinkLoading, setIsMagicLinkLoading] =
    React.useState<boolean>(false);
  const [magicLinkError, setMagicLinkError] = React.useState<string>("");

  /*
   * A server that says it takes no sign-in links - turned off by a master
   * admin. Only when it said so: an answer that could not be read leaves the
   * button, and the server decides.
   */
  const isMagicLinkTurnedOff: boolean =
    Boolean(props.isMagicLinkSignIn) &&
    signInMethodsRead.signInMethods !== null &&
    !signInMethodsRead.signInMethods.isMagicLinkLoginEnabled;

  /*
   * A visitor who is already signed in is sent on to the Dashboard -- once,
   * as the page mounts. Not on every render: a sign-in on this page stores
   * the user and navigates to the Dashboard itself (LoginUtil.login), the
   * form then re-renders the page as it stops loading, and a second
   * navigation from here would abort the first.
   */
  React.useEffect(() => {
    if (UserUtil.isLoggedIn()) {
      // Somebody already signed in has no use for a sign-in link.
      if (props.isMagicLinkSignIn) {
        SensitiveUrlToken.clear();
      }

      Navigation.navigate(DASHBOARD_URL);
    }
  }, []);

  /*
   * The email and password the sign-in form last submitted, kept for the
   * two-factor steps, which send them again. Never what the form shows or
   * locks: see formStartValues.
   */
  const [initialValues, setInitialValues] = React.useState<JSONObject>({});

  /*
   * What the sign-in form starts with: the address a link opened the page
   * with (?email=), if any. The Email field stays editable, before an
   * attempt and after one. It used to turn read-only as soon as
   * `initialValues` held an email - and every attempt stores what it
   * submitted there, so a wrong password locked a mistyped address in place
   * until the page was reloaded. A link's address never reached the field
   * either: it was locked, and empty.
   */
  const [formStartValues] = React.useState<JSONObject | undefined>(
    (): JSONObject | undefined => {
      const email: string | null = Navigation.getQueryStringByName("email");
      return email ? { email: email } : undefined;
    },
  );
  const [passkeyStage, setPasskeyStage] = React.useState<PasskeyStage>("idle");
  const isPasskeyLoading: boolean = passkeyStage !== "idle";
  const [isPasskeySupported] = React.useState<boolean>(WebAuthn.isSupported);
  const [isPasswordLoading, setIsPasswordLoading] =
    React.useState<boolean>(false);
  const [passkeyError, setPasskeyError] = React.useState<string>("");
  const [passkeyNotice, setPasskeyNotice] =
    React.useState<PasskeyNotice | null>(null);
  const passkeyInProgress: React.MutableRefObject<boolean> =
    React.useRef<boolean>(false);
  const passkeyAttempt: React.MutableRefObject<PasskeyAttempt | null> =
    React.useRef<PasskeyAttempt | null>(null);

  React.useEffect(() => {
    return () => {
      passkeyAttempt.current?.controller.abort();
      passkeyAttempt.current = null;
    };
  }, []);

  React.useEffect(() => {
    if (passkeyNotice) {
      document.getElementById("passkey-login")?.focus();
    }
  }, [passkeyNotice]);

  const [showTwoFactorAuth, setShowTwoFactorAuth] =
    React.useState<boolean>(false);

  const [totpAuthList, setTotpAuthList] = React.useState<UserTotpAuth[]>([]);

  const [webAuthnList, setWebAuthnList] = React.useState<UserWebAuthn[]>([]);

  const [selectedTotpAuth, setSelectedTotpAuth] = React.useState<
    UserTotpAuth | undefined
  >(undefined);

  const [selectedWebAuthn, setSelectedWebAuthn] = React.useState<
    UserWebAuthn | undefined
  >(undefined);

  /*
   * How many unused recovery codes the account has, as reported by /login
   * alongside the list of factors.
   *
   * It decides what the recovery screen SAYS, never whether that screen can be
   * reached. It used to decide both, and the result was the bug this file was
   * reworked for: because nothing minted codes at setup time, the count was
   * zero for very nearly every account, so the only recovery affordance on the
   * page rendered for very nearly nobody. A user who had lost their phone got
   * a list of one method they could not use and no other text of any kind --
   * indistinguishable from a build where the feature had never shipped.
   *
   * A dead end is worse than a form that refuses: the form at least names the
   * thing they are missing and tells them who can reset it.
   */
  const [backupCodeCount, setBackupCodeCount] = React.useState<number | null>(
    null,
  );

  /*
   * Whether we POSITIVELY KNOW this account has no recovery codes.
   *
   * Deliberately not `!backupCodeCount`. The server OMITS the count when it
   * could not read it, and null therefore means "unknown", not "none" --
   * treating the two the same would tell a user holding ten printed codes
   * that they have none and should go and find an administrator, at the exact
   * moment a transient database fault made the count unreadable. Unknown has
   * to behave like "there may be codes", which is the same rule the profile
   * card applies to the same question.
   */
  const isKnownToHaveNoBackupCodes: boolean = backupCodeCount === 0;

  /*
   * True once the user has chosen to sign in with a recovery code instead of
   * the factor they cannot reach. Kept separate from `selectedTotpAuth` /
   * `selectedWebAuthn` rather than folded in as a third "method", because it
   * is not one -- there is no row to select, and the screen it opens posts to
   * a different endpoint.
   */
  const [isUsingBackupCode, setIsUsingBackupCode] =
    React.useState<boolean>(false);

  /*
   * An authenticated user whose sign-in is finished on the server but is being
   * held here for one more screen: either "save the codes we just minted for
   * you" or "you have no codes, want some?".
   *
   * Held rather than redirected because both screens are about material the
   * dashboard cannot show them later -- the plaintext of a backup code exists
   * exactly once, in the response that carried it. Redirecting first and
   * nagging afterwards would mean nagging with nothing to hand over.
   */
  type PendingLogin = {
    user: User;
    miscData: JSONObject;
  };

  const [pendingLogin, setPendingLogin] = React.useState<
    PendingLogin | undefined
  >(undefined);

  /*
   * Recovery codes to show exactly once, then never again. Either minted by
   * the server as part of a forced enrolment, or generated on request from the
   * screen below.
   */
  const [codesToSave, setCodesToSave] = React.useState<Array<string>>([]);

  /*
   * The user has to tick "I have saved these" before "Continue" will take
   * them to the dashboard. Not ceremony: continuing without saving is
   * unrecoverable, which is the one mistake on this screen that trying again
   * cannot fix.
   */
  const [hasSavedCodes, setHasSavedCodes] = React.useState<boolean>(false);

  const [isGeneratingBackupCodes, setIsGeneratingBackupCodes] =
    React.useState<boolean>(false);
  const [generateBackupCodesError, setGenerateBackupCodesError] =
    React.useState<string>("");

  /*
   * Set when the server answers a password login with "this account is
   * required to use two factor auth and has nothing set up yet". Holding it
   * means the user is mid-enrolment: they have proved their password but they
   * have NO session, and they will not get one until they type a code that
   * verifies against the secret behind this QR code. See
   * App/FeatureSet/Identity/API/Authentication.ts.
   */
  type TotpEnrolment = {
    twoFactorAuthId: string;
    twoFactorOtpUrl: string;
  };

  const [totpEnrolment, setTotpEnrolment] = React.useState<
    TotpEnrolment | undefined
  >(undefined);

  /*
   * WHICH SECOND STEP AN ENROLMENT SETS UP (#9764,
   * Common/Types/Accounts/SecondStepEnrolment): an authenticator app - the
   * QR code /login sent - or a security key, which is a USB or NFC key or
   * this device's own fingerprint, face or screen lock. Null while the
   * person chooses. A browser that cannot register a key (an insecure page,
   * no WebAuthn) has only the app to offer, and goes straight to it, as the
   * page always did.
   */
  const enrolmentChoices: Array<SecondStepEnrolmentChoice> =
    getSecondStepEnrolmentChoices(isPasskeySupported);

  const [enrolmentChoice, setEnrolmentChoice] =
    React.useState<SecondStepEnrolmentChoice | null>(null);

  // The choice the person has picked, before they press Continue.
  const [pickedEnrolmentChoice, setPickedEnrolmentChoice] =
    React.useState<SecondStepEnrolmentChoice>(
      SecondStepEnrolmentChoice.AuthenticatorApp,
    );

  const [isRegisteringSecurityKey, setIsRegisteringSecurityKey] =
    React.useState<boolean>(false);

  // Where an enrolment starts: the choice, or the only way there is.
  const getFirstEnrolmentChoice: () => SecondStepEnrolmentChoice | null =
    (): SecondStepEnrolmentChoice | null => {
      return enrolmentChoices.length > 1 ? null : enrolmentChoices[0]!;
    };

  type TwoFactorMethod = {
    type: "totp" | "webauthn";
    item: UserTotpAuth | UserWebAuthn;
  };

  const twoFactorMethods: TwoFactorMethod[] = [
    ...totpAuthList.map((item: UserTotpAuth) => {
      return { type: "totp" as const, item };
    }),
    ...webAuthnList.map((item: UserWebAuthn) => {
      return { type: "webauthn" as const, item };
    }),
  ];

  const [isTwoFactorAuthLoading, setIsTwoFactorAuthLoading] =
    React.useState<boolean>(false);
  const [twofactorAuthError, setTwoFactorAuthError] =
    React.useState<string>("");
  const isSubmittingTwoFactorRef: React.MutableRefObject<boolean> =
    React.useRef<boolean>(false);
  const backupCodesListRef: React.RefObject<HTMLDivElement> =
    React.useRef<HTMLDivElement>(null);
  const backupCodesCopy: ClipboardCopy = useClipboardCopy();

  const isCaptchaEnabled: boolean =
    CAPTCHA_ENABLED && Boolean(CAPTCHA_SITE_KEY);

  const [shouldResetCaptcha, setShouldResetCaptcha] =
    React.useState<boolean>(false);
  const [captchaResetSignal, setCaptchaResetSignal] = React.useState<number>(0);

  const handleCaptchaReset: () => void = React.useCallback(() => {
    setCaptchaResetSignal((current: number) => {
      return current + 1;
    });
  }, []);
  const hasPrefilledEmail: boolean = Boolean(formStartValues?.["email"]);
  const shouldAutofocusLoginField: boolean =
    !isPasskeyLoading && !passkeyNotice;

  let loginFields: Array<ModelField<User>> = [
    {
      field: {
        email: true,
      },
      fieldType: FormFieldSchemaType.Email,
      placeholder: "jeff@example.com",
      required: true,
      title: t("common.email"),
      dataTestId: "email",
      autoFocus: shouldAutofocusLoginField && !hasPrefilledEmail,
      disableSpellCheck: true,
    },
    {
      field: {
        password: true,
      },
      title: t("common.password"),
      required: true,
      // No length check: a password set before the rule (#9123) still signs in.
      fieldType: FormFieldSchemaType.Password,
      // The sign-in password: password managers fill it.
      autoComplete: "current-password",
      isOwnCredential: true,
      showPasswordToggle: true,
      autoFocus: shouldAutofocusLoginField && hasPrefilledEmail,
      sideLink: {
        text: t("login.forgotPassword"),
        url: new Route("/accounts/forgot-password"),
        openLinkInNewTab: false,
      },
      dataTestId: "password",
      disableSpellCheck: true,
    },
  ];

  if (isCaptchaEnabled) {
    loginFields = loginFields.concat([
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

  useAsyncEffect(async () => {
    if (selectedWebAuthn) {
      setIsTwoFactorAuthLoading(true);
      try {
        /*
         * With the email and password again (or the sign-in link's token),
         * as the key's answer below is sent: the server hands a key's
         * options only to a sign-in that proves the account (#9822).
         */
        const result: HTTPResponse<JSONObject> = await API.post({
          url: GENERATE_WEBAUTHN_AUTH_OPTIONS_API_URL,
          data: {
            data: {
              ...initialValues,
            },
          },
        });

        if (result instanceof HTTPErrorResponse) {
          throw result;
        }

        const credential: JSONObject = await WebAuthn.authenticate(
          result.data["options"] as JSONObject,
        );

        // Verify
        const verifyResult: HTTPResponse<JSONObject> = await API.post({
          url: VERIFY_WEBAUTHN_AUTH_API_URL,
          data: {
            data: {
              ...initialValues,
              credential: credential,
            },
          },
        });

        if (verifyResult instanceof HTTPErrorResponse) {
          throw verifyResult;
        }

        const user: User = User.fromJSON(
          verifyResult.data as JSONObject,
          User,
        ) as User;
        const miscData: JSONObject = getMiscData(verifyResult);

        completeTwoFactorLogin(
          user as User,
          miscData,
          isKnownToHaveNoBackupCodes,
        );
      } catch (error) {
        setTwoFactorAuthError(API.getFriendlyErrorMessage(error as Error));
      }
      setIsTwoFactorAuthLoading(false);
    }
  }, [selectedWebAuthn]);

  type LoginFunction = (user: User, miscData: JSONObject) => void;

  const login: LoginFunction = (user: User, miscData: JSONObject): void => {
    if (user instanceof User && user && user.email) {
      UiAnalytics.userAuth(user.email);
      UiAnalytics.capture("accounts/login");
    }

    LoginUtil.login({
      user: user,
      token: miscData ? miscData["token"] : undefined,
    });
  };

  type ContinueSignInFunction = (
    value: User | JSONObject,
    miscData: JSONObject | undefined,
  ) => void;

  /*
   * Takes a sign-in on from what its first step answered - the password
   * form's, or a sign-in link's: to a forced enrolment, to the two factor
   * challenge, or, for an account with neither, signed in.
   */
  const continueSignIn: ContinueSignInFunction = (
    value: User | JSONObject,
    miscData: JSONObject | undefined,
  ): void => {
    /*
     * Checked BEFORE the two-factor-method lists below, and the
     * order is load-bearing rather than stylistic. A user being
     * forced to enrol has ZERO methods set up, so that condition
     * is false for them -- putting this second would let control
     * fall straight through to login() and a redirect into a
     * dashboard the server never authorised, with no session
     * behind it.
     */
    if (miscData && miscData["twoFactorEnrolmentRequired"]) {
      setTotpEnrolment({
        twoFactorAuthId: miscData["twoFactorAuthId"] as string,
        twoFactorOtpUrl: miscData["twoFactorOtpUrl"] as string,
      });
      setPickedEnrolmentChoice(SecondStepEnrolmentChoice.AuthenticatorApp);
      setEnrolmentChoice(getFirstEnrolmentChoice());
      return;
    }

    if (
      miscData &&
      ((((miscData as JSONObject)["totpAuthList"] as JSONArray)?.length || 0) >
        0 ||
        (((miscData as JSONObject)["webAuthnList"] as JSONArray)?.length || 0) >
          0)
    ) {
      const totpAuthList: Array<UserTotpAuth> = UserTotpAuth.fromJSONArray(
        (miscData as JSONObject)["totpAuthList"] as JSONArray,
        UserTotpAuth,
      );
      const webAuthnList: Array<UserWebAuthn> = UserWebAuthn.fromJSONArray(
        (miscData as JSONObject)["webAuthnList"] as JSONArray,
        UserWebAuthn,
      );
      setTotpAuthList(totpAuthList);
      setWebAuthnList(webAuthnList);
      /*
       * A user with a single TOTP authenticator app and no security keys has
       * only one method to pick — open straight to the 6-digit code input
       * instead of making them click through a 1-item picker (#11895).
       */
      if (totpAuthList.length === 1 && webAuthnList.length === 0) {
        setSelectedTotpAuth(totpAuthList[0]);
        setSelectedWebAuthn(undefined);
      } else {
        setSelectedTotpAuth(undefined);
        setSelectedWebAuthn(undefined);
      }
      /*
       * Absent means "the server could not count them", which is
       * not the same as zero -- see `isKnownToHaveNoBackupCodes`.
       */
      const reportedBackupCodeCount: unknown = miscData["backupCodeCount"];

      setBackupCodeCount(
        typeof reportedBackupCodeCount === "number"
          ? reportedBackupCodeCount
          : null,
      );
      setShowTwoFactorAuth(true);
      return;
    }

    login(value as User, miscData as JSONObject);
  };

  type SignInWithMagicLinkFunction = () => Promise<void>;

  /*
   * The one click the page a sign-in link opens asks for. Opening the link
   * signs nobody in: mail filters that open every link in an email to scan
   * it - and some run the page's script while they do - would otherwise
   * spend the link before its owner ever saw it, and a link works once.
   *
   * The server answers as /login does. For an account with two factor
   * authentication the challenge follows on this page, and its steps send
   * the link's token where a password sign-in sends the password (the
   * server spends the link only once the whole sign-in succeeds), and the
   * address the server answered with: what the steps' limits count, and
   * what a security key's challenge is asked for.
   *
   * A link the server refuses - used, expired, replaced by a newer one,
   * turned off - is dropped from the tab, and the page offers a new one. One
   * that could not be checked (the server could not be reached) is kept, so
   * pressing Sign In again still works.
   */
  const signInWithMagicLink: SignInWithMagicLinkFunction =
    async (): Promise<void> => {
      setIsMagicLinkLoading(true);
      setMagicLinkError("");

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: MAGIC_LINK_LOGIN_API_URL,
            data: {
              data: {
                [MAGIC_LINK_TOKEN_FIELD]: magicLinkToken,
              },
            },
          });

        if (response instanceof HTTPErrorResponse) {
          // Refused for what the link is: it will not work again.
          if (response.statusCode >= 400 && response.statusCode < 500) {
            SensitiveUrlToken.clear();
            setMagicLinkToken("");
          }

          setMagicLinkError(API.getFriendlyMessage(response));
          setIsMagicLinkLoading(false);
          return;
        }

        const user: User = User.fromJSON(
          response.data as JSONObject,
          User,
        ) as User;

        setInitialValues({
          email: user.email?.toString() || "",
          [MAGIC_LINK_TOKEN_FIELD]: magicLinkToken,
        });

        /*
         * The page holds the token for the steps still to come; the tab
         * keeps no other copy of it.
         */
        SensitiveUrlToken.clear();

        continueSignIn(user, getMiscData(response));
      } catch (error) {
        setMagicLinkError(API.getFriendlyMessage(error));
      }

      setIsMagicLinkLoading(false);
    };

  type SignInWithPasskeyFunction = () => Promise<void>;

  const signInWithPasskey: SignInWithPasskeyFunction =
    async (): Promise<void> => {
      if (passkeyInProgress.current || isPasswordLoading) {
        return;
      }

      /*
       * A browser that cannot use passkeys says so when somebody asks for
       * one, not on every visit, and asks the server for nothing.
       */
      if (!isPasskeySupported) {
        setPasskeyError("");
        setPasskeyNotice(
          window.isSecureContext === false
            ? "login.passkey.insecure"
            : "login.passkey.unsupported",
        );
        return;
      }

      passkeyInProgress.current = true;
      const attempt: PasskeyAttempt = {
        controller: new AbortController(),
        canCancel: true,
      };
      passkeyAttempt.current = attempt;
      setPasskeyStage("preparing");
      setPasskeyError("");
      setPasskeyNotice(null);

      try {
        WebAuthn.ensureSupported();
        const optionsResponse: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: PASSKEY_LOGIN_OPTIONS_API_URL,
            data: {},
            options: { signal: attempt.controller.signal },
          });

        if (
          passkeyAttempt.current !== attempt ||
          attempt.controller.signal.aborted
        ) {
          return;
        }

        if (optionsResponse instanceof HTTPErrorResponse) {
          throw optionsResponse;
        }

        setPasskeyStage("prompt");
        const credential: JSONObject = await WebAuthn.authenticate(
          optionsResponse.data["options"] as JSONObject,
          attempt.controller.signal,
        );

        if (
          passkeyAttempt.current !== attempt ||
          attempt.controller.signal.aborted
        ) {
          return;
        }

        // Once verification starts, canceling a request cannot undo its session.
        attempt.canCancel = false;
        setPasskeyStage("verifying");
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: PASSKEY_LOGIN_API_URL,
            data: { credential: credential },
          });

        if (passkeyAttempt.current !== attempt) {
          return;
        }

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        login(
          User.fromJSON(response.data, User) as User,
          getMiscData(response),
        );
      } catch (error) {
        if (passkeyAttempt.current !== attempt) {
          return;
        }

        if (
          error instanceof Error &&
          (error.name === "NotAllowedError" || error.name === "AbortError")
        ) {
          setPasskeyNotice("login.passkey.notCompleted");
        } else {
          setPasskeyError(WebAuthn.getErrorMessage(error, "sign-in"));
        }
      } finally {
        if (passkeyAttempt.current === attempt) {
          passkeyAttempt.current = null;
          passkeyInProgress.current = false;
          setPasskeyStage("idle");
        }
      }
    };

  const cancelPasskeySignIn: () => void = (): void => {
    const attempt: PasskeyAttempt | null = passkeyAttempt.current;
    if (!attempt?.canCancel) {
      return;
    }

    passkeyAttempt.current = null;
    attempt.controller.abort();
    passkeyInProgress.current = false;
    setPasskeyStage("idle");
    setPasskeyNotice("login.passkey.cancelled");
  };

  const passkeyStageText: { option: string; status: string } | null =
    passkeyStage === "idle" ? null : PASSKEY_STAGE_TEXT[passkeyStage];

  /*
   * A browser that cannot use passkeys has said so (see signInWithPasskey).
   * From then on the option is drawn as unavailable, and says so to a screen
   * reader, instead of looking like something to click again. The notice
   * stays for as long as the page does: nothing clears it there.
   */
  const isPasskeyUnavailable: boolean =
    !isPasskeySupported && Boolean(passkeyNotice);

  /*
   * How the passkey option looks (SignInOptionStyle): unavailable once a
   * browser without passkeys has said so; busy, at full strength, while its
   * own attempt runs; paused, faded, while the password form is signing in,
   * which it waits for; and otherwise ready.
   */
  const passkeyOptionState: SignInOptionState = isPasskeyUnavailable
    ? "unavailable"
    : isPasskeyLoading
      ? "busy"
      : isPasswordLoading
        ? "paused"
        : "ready";

  type ReadBackupCodesFunction = (miscData: JSONObject) => Array<string>;

  /*
   * The plaintext codes a forced enrolment minted, if it minted any.
   *
   * Only the enrolment response ever carries them, and it carries them once:
   * the server stores keyed digests, so this array is the only copy that will
   * ever exist anywhere. Read defensively -- an older server that does not
   * send the key must leave the flow exactly as it was.
   */
  const readBackupCodes: ReadBackupCodesFunction = (
    miscData: JSONObject,
  ): Array<string> => {
    const codes: unknown = miscData["backupCodes"];

    if (!Array.isArray(codes)) {
      return [];
    }

    return codes.map((code: unknown) => {
      return String(code);
    });
  };

  type BackupCodeOfferSuppressedFunction = (user: User) => boolean;

  /*
   * Whether this browser has recently been told to stop asking THIS account to
   * set recovery codes up.
   *
   * The offer below interrupts a sign-in that has already succeeded, which is
   * defensible once and is a tax if it happens on every login for the rest of
   * the account's life. It is worst on an instance where the generate route is
   * failing: a button that cannot work and a link that says "later", every
   * time, with no way to mean it.
   *
   * Bounded rather than permanent. Having no recovery codes is a state that
   * matters and a user who dismisses it today should be asked again -- just
   * not tomorrow. Scoped to the user id so a shared machine does not silence
   * the prompt for the next person to sign in on it.
   *
   * Best effort by design: this is a nag, not a control, so a browser with no
   * usable storage simply gets asked every time rather than failing anything.
   */
  const isBackupCodeOfferSuppressed: BackupCodeOfferSuppressedFunction = (
    user: User,
  ): boolean => {
    try {
      const skippedAt: JSONValue = LocalStorage.getItem(
        `${BACKUP_CODE_OFFER_SKIPPED_KEY}:${user.id?.toString() || ""}`,
      );

      if (!skippedAt) {
        return false;
      }

      const skippedAtMilliseconds: number = Number(skippedAt);

      if (!Number.isFinite(skippedAtMilliseconds)) {
        return false;
      }

      return (
        Date.now() - skippedAtMilliseconds <
        BACKUP_CODE_OFFER_SNOOZE_MILLISECONDS
      );
    } catch {
      return false;
    }
  };

  type SuppressBackupCodeOfferFunction = (user: User) => void;

  const suppressBackupCodeOffer: SuppressBackupCodeOfferFunction = (
    user: User,
  ): void => {
    try {
      LocalStorage.setItem(
        `${BACKUP_CODE_OFFER_SKIPPED_KEY}:${user.id?.toString() || ""}`,
        Date.now().toString(),
      );
    } catch {
      /*
       * Private browsing, a full quota, storage disabled by policy. The user
       * still gets past this screen -- `login()` is called either way -- they
       * are simply asked again next time.
       */
    }
  };

  type CompleteTwoFactorLoginFunction = (
    user: User,
    miscData: JSONObject,
    accountHasNoCodes: boolean,
  ) => void;

  /*
   * Where every SECOND STEP ends -- the TOTP challenge, the security key, the
   * backup code, and the forced enrolment.
   *
   * The server has already signed the user in by the time this runs. What it
   * decides is whether there is one more screen to show before the redirect,
   * and there are exactly two reasons there might be:
   *
   *  - the enrolment just minted a set of recovery codes. They are in this
   *    response and nowhere else, ever, so they get shown before anything
   *    navigates away from them;
   *  - the account signed in with a second factor and has NO recovery codes.
   *    This is the population the whole issue was about: everybody who set two
   *    factor auth up before codes existed, and everybody an admin has just
   *    reset. They are one lost phone from a support ticket and nothing in the
   *    product has ever told them so. The offer is skippable -- being unable
   *    to finish signing in would be a worse bug than the one being fixed --
   *    but it is made at the one moment the user is demonstrably thinking
   *    about their second factor.
   *
   * The plain password login does NOT come through here. An account with no
   * two factor auth at all has no recovery codes to be missing, and prompting
   * it for some would be prompting for a credential to a lock it does not have.
   */
  const completeTwoFactorLogin: CompleteTwoFactorLoginFunction = (
    user: User,
    miscData: JSONObject,
    accountHasNoCodes: boolean,
  ): void => {
    const mintedCodes: Array<string> = readBackupCodes(miscData);

    if (mintedCodes.length > 0) {
      backupCodesCopy.reset();
      setHasSavedCodes(false);
      setCodesToSave(mintedCodes);
      setPendingLogin({ user: user, miscData: miscData });
      return;
    }

    if (accountHasNoCodes && !isBackupCodeOfferSuppressed(user)) {
      setGenerateBackupCodesError("");
      setPendingLogin({ user: user, miscData: miscData });
      return;
    }

    login(user, miscData);
  };

  type GetSecurityKeyErrorFunction = (error: unknown) => string;

  /*
   * What a registration the browser did not finish says, in the reader's
   * language: the prompt closed or timed out, or the key is one this
   * account has already. Anything else - the server's refusal, a network
   * failure - is said as every other error on this page is.
   */
  const getSecurityKeyError: GetSecurityKeyErrorFunction = (
    error: unknown,
  ): string => {
    if (error instanceof Error || error instanceof DOMException) {
      if (error.name === "NotAllowedError" || error.name === "AbortError") {
        return t("login.twoFactorEnrolment.securityKeyNotCompleted");
      }

      if (error.name === "InvalidStateError") {
        return t("login.twoFactorEnrolment.securityKeyAlreadyRegistered");
      }
    }

    return API.getFriendlyErrorMessage(error as Error);
  };

  type RegisterSecurityKeyFunction = () => Promise<void>;

  /*
   * Sets up a security key to finish an enrolment (#9764): the options for
   * the browser's prompt, the prompt itself, then the key's answer, which
   * signs the person in. There is no session until then, so both requests
   * carry the email and password again - or the sign-in link's token - as
   * the authenticator app's code does. The backup codes a first second step
   * comes with are shown once, before the dashboard opens
   * (completeTwoFactorLogin).
   */
  const registerSecurityKey: RegisterSecurityKeyFunction =
    async (): Promise<void> => {
      if (isRegisteringSecurityKey) {
        return;
      }

      setIsRegisteringSecurityKey(true);
      setTwoFactorAuthError("");

      try {
        const optionsResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.post({
            url: SECURITY_KEY_ENROLMENT_OPTIONS_API_URL,
            data: {
              data: {
                ...initialValues,
              },
            },
          });

        if (optionsResult instanceof HTTPErrorResponse) {
          throw optionsResult;
        }

        let credential: JSONObject;

        try {
          credential = await WebAuthn.register(
            optionsResult.data["options"] as JSONObject,
          );
        } catch (error) {
          setTwoFactorAuthError(getSecurityKeyError(error));
          return;
        }

        const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.post({
            url: VERIFY_SECURITY_KEY_ENROLMENT_API_URL,
            data: {
              data: {
                ...initialValues,
                credential: credential,
              },
            },
          });

        if (result instanceof HTTPErrorResponse) {
          throw result;
        }

        const user: User = User.fromJSON(
          result["data"] as JSONObject,
          User,
        ) as User;

        /*
         * The recovery codes minted behind this enrolment, and whether the
         * account already had some, as for the authenticator app's code.
         */
        const enrolmentMiscData: JSONObject = getMiscData(result);

        completeTwoFactorLogin(
          user,
          enrolmentMiscData,
          enrolmentMiscData["hasBackupCodes"] !== true,
        );
      } catch (error) {
        setTwoFactorAuthError(getSecurityKeyError(error));
      } finally {
        setIsRegisteringSecurityKey(false);
      }
    };

  type GenerateBackupCodesFunction = () => Promise<void>;

  /*
   * Mint a set for the signed-in user and put it on screen.
   *
   * The session cookie `finalizeUserLogin` set a moment ago is what
   * authenticates this, which is why it can only be offered AFTER the second
   * step and never on the challenge screen itself. The route is the same one
   * the profile card uses.
   */
  const generateBackupCodes: GenerateBackupCodesFunction =
    async (): Promise<void> => {
      setIsGeneratingBackupCodes(true);
      setGenerateBackupCodesError("");

      try {
        const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.post<JSONObject>({
            url: GENERATE_BACKUP_CODES_API_URL,
            data: {},
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        const codes: Array<string> = (
          (response.data["codes"] as Array<unknown>) || []
        ).map((code: unknown) => {
          return String(code);
        });

        /*
         * An empty set would leave the user staring at a screen with nothing
         * on it and a Continue button they cannot press, so it is reported as
         * the failure it is rather than rendered.
         */
        if (codes.length === 0) {
          throw new Error(t("login.backupCodes.generateFailed"));
        }

        backupCodesCopy.reset();
        setHasSavedCodes(false);
        setCodesToSave(codes);
      } catch (error) {
        setGenerateBackupCodesError(
          API.getFriendlyErrorMessage(error as Error),
        );
      }

      setIsGeneratingBackupCodes(false);
    };

  type DownloadBackupCodesFunction = () => void;

  /*
   * Hand the codes over as a file.
   *
   * Offered alongside the on-screen list because the two failure modes are
   * different people: somebody who reads a grid of ten codes and clicks on
   * without copying any of them, and somebody who saves the file and never
   * opens it. Mirrors what the profile card does with the same set, down to
   * the file name, so a user who has both does not end up with two differently
   * named files and no idea which is current.
   */
  const downloadBackupCodes: DownloadBackupCodesFunction = (): void => {
    if (codesToSave.length === 0) {
      return;
    }

    const content: string = [
      t("login.backupCodes.fileHeading"),
      "",
      t("login.backupCodes.fileInstruction"),
      "",
      ...codesToSave,
      "",
    ].join("\n");

    const blob: Blob = new Blob([content], {
      type: "text/plain;charset=utf-8;",
    });
    const url: string = window.URL.createObjectURL(blob);
    const anchor: HTMLAnchorElement = document.createElement("a");
    anchor.href = url;
    anchor.download = "oneuptime-backup-codes.txt";
    document.body.appendChild(anchor);
    anchor.click();
    document.body.removeChild(anchor);
    window.URL.revokeObjectURL(url);
  };

  /*
   * Why the page a sign-in link opens cannot sign anybody in, when it
   * cannot: the server takes no sign-in links now, or the tab has no link
   * (opened without one, or one the server refused, whose reason is shown
   * instead).
   */
  const magicLinkCannotSignInMessage: string | null = isMagicLinkTurnedOff
    ? t("login.magicLink.turnedOff")
    : !magicLinkToken && !magicLinkError
      ? t("login.magicLink.noLink")
      : null;

  const canSignInWithMagicLink: boolean =
    Boolean(magicLinkToken) && !isMagicLinkTurnedOff;

  if (signInMethodsRead.isReading) {
    return <AuthPageSkeleton />;
  }

  /*
   * The whole server requires single sign-on: the page offers only SSO, as
   * the single sign-on page does (issue #5193). Everyone but master admins
   * is refused a password anyway (SsoRequiredSignIn).
   */
  if (
    isSsoRequired &&
    !props.isMasterAdminSignIn &&
    signInMethodsRead.signInMethods
  ) {
    return (
      // While it loads, the shape the single sign-on page draws as it reads.
      <Suspense fallback={<AuthPageSkeleton fields={1} />}>
        <LoginWithSsoPage
          signInMethods={signInMethodsRead.signInMethods}
          showEditionLabel={true}
        />
      </Suspense>
    );
  }

  return (
    <div className="flex min-h-full flex-col justify-center py-8 px-4 sm:py-12 sm:px-6 lg:px-8">
      <div className="w-full max-w-md mx-auto">
        <ProductLogo />
        {/*
         * Which OneUptime edition this is, and its license: not on an
         * installation that goes by a name of its own (ProductBranding),
         * whose sign-in page is its own. Its master admins still find the
         * license in the Admin Dashboard, on Settings > License.
         */}
        {!isProductRenamed() && (
          <div className="mt-4 flex justify-center">
            <EditionLabel />
          </div>
        )}
        {/*
         * The heading is the only thing on screen that names which of the six
         * states the card below is in, so `pendingLogin` has to come FIRST and
         * every other branch has to exclude it. Without that, somebody being
         * shown the recovery codes their enrolment just minted would read
         * "Select two factor authentication method" over the top of them.
         */}
        {pendingLogin && (
          <>
            <h2 className="mt-4 sm:mt-6 text-center text-xl sm:text-2xl font-semibold tracking-tight text-gray-900">
              {codesToSave.length > 0
                ? t("login.backupCodes.title")
                : t("login.backupCodes.setUpTitle")}
            </h2>
            <p className="mt-2 text-balance text-center text-sm text-gray-600 px-2 sm:px-0">
              {codesToSave.length > 0
                ? t("login.backupCodes.subtitle")
                : t("login.backupCodes.setUpSubtitle")}
            </p>
          </>
        )}

        {!pendingLogin &&
          !showTwoFactorAuth &&
          !totpEnrolment &&
          props.isMagicLinkSignIn && (
            <>
              <h2 className="mt-4 sm:mt-6 text-center text-xl sm:text-2xl font-semibold tracking-tight text-gray-900">
                {t("login.magicLink.title")}
              </h2>
              {canSignInWithMagicLink && (
                <p className="mt-2 text-balance text-center text-sm text-gray-600 px-2 sm:px-0">
                  {t("login.magicLink.subtitle")}
                </p>
              )}
            </>
          )}

        {!pendingLogin &&
          !showTwoFactorAuth &&
          !totpEnrolment &&
          !props.isMagicLinkSignIn && (
            <>
              <h2 className="mt-4 sm:mt-6 text-center text-xl sm:text-2xl font-semibold tracking-tight text-gray-900">
                {isMasterAdminPasswordPage
                  ? t("adminLogin.title")
                  : t("login.title")}
              </h2>
              {/*
               * Balanced: on a phone the line breaks in the middle of the
               * list rather than leaving its last word, "passkey", alone.
               */}
              <p className="mt-2 text-center text-sm text-gray-600 px-2 sm:px-0 text-balance">
                {isMasterAdminPasswordPage
                  ? t("adminLogin.subtitle")
                  : t("login.subtitle")}
              </p>
              {/*
               * Why they were signed out, when the server ended their
               * session: its length or idle timeout was reached.
               */}
              <SessionEndedNotice className="mt-6 text-start" />
            </>
          )}

        {!pendingLogin && showTwoFactorAuth && (
          <>
            <h2 className="mt-4 sm:mt-6 text-center text-xl sm:text-2xl font-semibold tracking-tight text-gray-900">
              {t("login.twoFactor.title")}
            </h2>
            <p className="mt-2 text-balance text-center text-sm text-gray-600 px-2 sm:px-0">
              {/*
               * "Select two factor authentication method" is true of exactly
               * one of the four screens this heading sits over, and it used to
               * be printed over all four -- including the recovery form, where
               * it tells somebody who has already told us they cannot use
               * their method to go and pick one. It is also wrong on the
               * commonest account there is, the one with a single factor,
               * where nothing is being selected at all.
               */}
              {isUsingBackupCode
                ? t("login.twoFactor.recoverySubtitle")
                : !selectedTotpAuth &&
                    !selectedWebAuthn &&
                    twoFactorMethods.length > 1
                  ? t("login.twoFactor.subtitle")
                  : t("login.twoFactor.confirmSubtitle")}
            </p>
          </>
        )}

        {!pendingLogin && !showTwoFactorAuth && totpEnrolment && (
          <>
            <h2 className="mt-4 sm:mt-6 text-center text-xl sm:text-2xl font-semibold tracking-tight text-gray-900">
              {t("login.twoFactorEnrolment.title")}
            </h2>
            <p className="mt-2 text-balance text-center text-sm text-gray-600 px-2 sm:px-0">
              {t("login.twoFactorEnrolment.subtitle")}
            </p>
          </>
        )}
      </div>

      <div className="mt-6 sm:mt-8 w-full max-w-md mx-auto">
        <div className="bg-white py-6 px-4 rounded-xl border border-gray-200/80 shadow-sm sm:py-8 sm:px-10">
          {/*
           * SHOWN ONCE, AND ONLY ONCE.
           *
           * These strings are stored as keyed digests and nothing can produce
           * them again -- not this page after a refresh, not the dashboard,
           * not a master admin, not somebody holding a database dump. So the
           * only way out is "Continue", it is disabled until the checkbox is
           * ticked, and there is deliberately no dismiss, no Escape and no
           * backdrop: every one of those is a way to lose ten codes by reflex,
           * on the screen whose entire purpose is that they are not lost.
           */}
          {pendingLogin && codesToSave.length > 0 && (
            <div className="space-y-4">
              <div className="rounded-md bg-yellow-50 p-4 text-sm text-yellow-800">
                <span className="font-medium">
                  {t("login.backupCodes.showOnceStrong")}
                </span>{" "}
                {t("login.backupCodes.showOnce")}
              </div>

              <div
                ref={backupCodesListRef}
                className="grid grid-cols-2 gap-2 rounded-lg border border-gray-200 bg-gray-50 p-4"
                data-testid="backup-codes-list"
              >
                {codesToSave.map((code: string, index: number) => {
                  return (
                    <div
                      key={index}
                      className="font-mono text-sm tracking-wider text-gray-900"
                      data-testid="backup-code-value"
                    >
                      {code}
                    </div>
                  );
                })}
              </div>

              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center gap-4">
                  <button
                    type="button"
                    data-testid="backup-codes-copy"
                    onClick={async () => {
                      const copied: boolean = await backupCodesCopy.copy(
                        codesToSave.join("\n"),
                      );
                      if (!copied) {
                        Clipboard.selectForManualCopy(
                          backupCodesListRef.current,
                        );
                      }
                    }}
                    className="inline-flex items-center gap-1.5 rounded text-sm font-medium text-indigo-600 hover:text-indigo-800 cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  >
                    <Icon
                      icon={
                        backupCodesCopy.status === "copied"
                          ? IconProp.Check
                          : IconProp.Copy
                      }
                      className="h-4 w-4"
                    />
                    <span>
                      {backupCodesCopy.status === "copied"
                        ? t("login.backupCodes.copied")
                        : t("login.backupCodes.copy")}
                    </span>
                  </button>

                  <Link
                    onClick={() => {
                      downloadBackupCodes();
                    }}
                    className="inline-flex items-center gap-1.5 text-indigo-500 hover:text-indigo-900 cursor-pointer text-sm"
                  >
                    {t("login.backupCodes.download")}
                  </Link>
                </div>

                {backupCodesCopy.status === "failed" && (
                  <p
                    role="status"
                    data-testid="backup-codes-copy-failed"
                    className="text-xs text-gray-600"
                  >
                    {t("login.backupCodes.copyFailed")}
                  </p>
                )}
              </div>

              <label className="flex items-start gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  data-testid="backup-codes-saved-checkbox"
                  className="mt-1 h-4 w-4 rounded border-gray-300 text-indigo-600"
                  checked={hasSavedCodes}
                  onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                    setHasSavedCodes(event.target.checked);
                  }}
                />
                <span className="text-sm text-gray-700">
                  {t("login.backupCodes.savedConfirmation")}
                </span>
              </label>

              <Button
                title={t("login.backupCodes.continue")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.PRIMARY}
                dataTestId="backup-codes-continue"
                style={BACKUP_CODES_ACTION_STYLE}
                disabled={!hasSavedCodes}
                onClick={() => {
                  const finished: PendingLogin = pendingLogin;

                  backupCodesCopy.reset();
                  setCodesToSave([]);
                  setHasSavedCodes(false);
                  setPendingLogin(undefined);

                  login(finished.user, finished.miscData);
                }}
              />
            </div>
          )}

          {/*
           * The offer made to everybody who set two factor auth up before
           * recovery codes existed, and to everybody an admin has just reset.
           * They are signed in at this point; the only thing standing between
           * them and a support ticket is the next lost phone, and this is the
           * one moment in the product where they are demonstrably thinking
           * about their second factor.
           *
           * Skippable, and that is not a hedge. A prompt that could wedge a
           * completed sign-in would be a worse bug than the one being fixed.
           */}
          {pendingLogin && codesToSave.length === 0 && (
            <div className="space-y-4">
              <div className="rounded-md bg-yellow-50 p-4 text-sm text-yellow-800">
                <span className="font-medium">
                  {t("login.backupCodes.noneStrong")}
                </span>{" "}
                {t("login.backupCodes.none")}
              </div>

              {generateBackupCodesError && (
                <ErrorMessage message={generateBackupCodesError} />
              )}

              <Button
                title={t("login.backupCodes.generate")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.PRIMARY}
                dataTestId="generate-backup-codes"
                style={BACKUP_CODES_ACTION_STYLE}
                isLoading={isGeneratingBackupCodes}
                disabled={isGeneratingBackupCodes}
                onClick={() => {
                  generateBackupCodes().catch(() => {
                    /* Surfaced through `generateBackupCodesError` above. */
                  });
                }}
              />

              <div className="text-center">
                <Link
                  onClick={() => {
                    const finished: PendingLogin = pendingLogin;

                    /*
                     * Recorded BEFORE the redirect. `login()` navigates away,
                     * so anything after it in this handler is running in a
                     * page that is being torn down.
                     */
                    suppressBackupCodeOffer(finished.user);

                    setPendingLogin(undefined);
                    login(finished.user, finished.miscData);
                  }}
                  className="text-indigo-500 hover:text-indigo-900 cursor-pointer text-sm"
                >
                  {t("login.backupCodes.skip")}
                </Link>
              </div>
            </div>
          )}

          {/*
           * THE PAGE A SIGN-IN LINK OPENS (Common/Types/Accounts/MagicLink):
           * one button in place of the password form, which signs in with the
           * link the tab was opened with (signInWithMagicLink). When the tab
           * has no link that works - none, or one the server refused - it says
           * why, and offers a new link instead.
           */}
          {!pendingLogin &&
            !showTwoFactorAuth &&
            !totpEnrolment &&
            props.isMagicLinkSignIn && (
              <div className="space-y-4">
                {(magicLinkError || magicLinkCannotSignInMessage) && (
                  <Alert
                    type={AlertType.DANGER}
                    title={magicLinkError || magicLinkCannotSignInMessage || ""}
                    dataTestId={MAGIC_LINK_SIGN_IN_ERROR_TEST_ID}
                  />
                )}

                {canSignInWithMagicLink && (
                  <Button
                    title={t("login.magicLink.submit")}
                    isTitleTranslated={true}
                    buttonStyle={ButtonStyleType.PRIMARY}
                    isLoading={isMagicLinkLoading}
                    disabled={isMagicLinkLoading}
                    dataTestId={MAGIC_LINK_SIGN_IN_BUTTON_TEST_ID}
                    style={{ width: "100%", marginInlineStart: "0px" }}
                    onClick={() => {
                      void signInWithMagicLink();
                    }}
                  />
                )}

                {/*
                 * A new link, drawn as the sign-in page draws its other ways
                 * in: an outlined button, as wide as the card.
                 */}
                {!canSignInWithMagicLink && !isMagicLinkTurnedOff && (
                  <SignInOptionLink
                    to={new Route(`/accounts/${MAGIC_LINK_ROUTE}`)}
                    id={MAGIC_LINK_NEW_LINK_TEST_ID}
                    dataTestId={MAGIC_LINK_NEW_LINK_TEST_ID}
                    icon={IconProp.Email}
                    title={t("login.magicLink.requestNewLink")}
                  />
                )}
              </div>
            )}

          {!pendingLogin &&
            !showTwoFactorAuth &&
            !totpEnrolment &&
            !props.isMagicLinkSignIn && (
              <>
                {/*
                 * The password form comes first, and its "Login" is the page's
                 * one filled button: it is how most people sign in. Under it,
                 * Google and Microsoft where this server offers them, after an
                 * "or", as normal buttons as wide and as tall as Login,
                 * outlined where Login is filled (SignInOptionStyle). Then one
                 * quiet line, "More ways to sign in", which opens single
                 * sign-on, a sign-in link by email and a passkey, last, as the
                 * same buttons. All five used to stand open under the form,
                 * and people could not tell which was theirs (#9023). Passkeys
                 * before that opened the card in a tinted panel of their own,
                 * which pushed the form people came for below the fold on a
                 * phone; and before that, the other ways in were centred text
                 * links, which read as small print rather than as choices.
                 *
                 * While a passkey attempt runs, the form is paused, and looks
                 * it: disabled, faded, and out of the pointer's reach, its
                 * links, the divider, the single sign-on, Google and Microsoft
                 * buttons and any captcha included. A bright Login that does nothing
                 * when clicked reads as broken, and a link that leaves the page
                 * while the server is finishing the sign-in would throw that
                 * sign-in away. Cancel, outside the form, brings it back. (The
                 * keyboard can still reach the form's links, as it always
                 * could: a fieldset does not disable links.)
                 */}
                <fieldset
                  disabled={isPasskeyLoading}
                  className="transition-opacity disabled:pointer-events-none disabled:opacity-50 motion-reduce:transition-none"
                >
                  <ModelForm<User>
                    modelType={User}
                    id="login-form"
                    name="Login"
                    initialValues={formStartValues}
                    fields={loginFields}
                    createOrUpdateApiUrl={apiUrl}
                    formType={FormType.Create}
                    submitButtonText={t("login.submitButton")}
                    onBeforeCreate={(data: User, miscDataProps: JSONObject) => {
                      if (passkeyInProgress.current) {
                        throw new Error(t("login.passkey.inProgress"));
                      }
                      setPasskeyError("");
                      /*
                       * What an attempt said is over once the form is used.
                       * What this browser cannot do stays said, next to the
                       * option it leaves unavailable.
                       */
                      if (isPasskeySupported) {
                        setPasskeyNotice(null);
                      }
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

                      setInitialValues(User.toJSON(data, User));
                      return Promise.resolve(data);
                    }}
                    onSubmitError={(message: string) => {
                      /*
                       * The server came to require SSO after this page read
                       * that it did not (or could not read it): read again,
                       * and the page offers SSO in place of this form.
                       */
                      if (
                        message === SSO_REQUIRED_SIGN_IN_MESSAGE &&
                        !props.isMasterAdminSignIn
                      ) {
                        signInMethodsRead.readAgain();
                      }
                    }}
                    onLoadingChange={(loading: boolean) => {
                      setIsPasswordLoading(loading);
                      if (!isCaptchaEnabled) {
                        return;
                      }

                      if (!loading && shouldResetCaptcha) {
                        setShouldResetCaptcha(false);
                        handleCaptchaReset();
                      }
                    }}
                    onSuccess={(
                      value: User | JSONObject,
                      miscData: JSONObject | undefined,
                    ) => {
                      continueSignIn(value, miscData);
                    }}
                    maxPrimaryButtonWidth={true}
                    footer={
                      /*
                       * The other ways in that leave this page. Google and
                       * Microsoft, where this server offers them, under an
                       * "or": one click, and known at a glance. Single
                       * sign-on and a sign-in link by email fold under "More
                       * ways to sign in" (MoreWaysToSignIn) with the passkey,
                       * so the card shows one clear way in, not five buttons
                       * (#9023). Inside the fieldset, so a passkey attempt
                       * pauses them with the form; the passkey option, last,
                       * follows the fieldset.
                       */
                      <div data-testid="sign-in-options">
                        {hasProviderSignIn && (
                          <>
                            <LabelledDivider
                              label={t("common.or")}
                              className="my-5"
                              dataTestId="sign-in-options-divider"
                            />
                            <div className="space-y-3">
                              {/*
                               * Not on the master admins' page: while the
                               * server requires SSO, Google and Microsoft sign
                               * nobody in.
                               */}
                              {isGoogleSignInOffered ? (
                                <GoogleSignInButton
                                  title={t("common.continueWithGoogle")}
                                />
                              ) : (
                                <></>
                              )}
                              {isMicrosoftSignInOffered ? (
                                <MicrosoftSignInButton
                                  title={t("login.signInWithMicrosoft")}
                                />
                              ) : (
                                <></>
                              )}
                            </div>
                          </>
                        )}
                        <MoreWaysToSignIn
                          isOpen={isMoreWaysOpen}
                          onToggle={toggleMoreWays}
                          className={hasProviderSignIn ? "mt-4" : "mt-5"}
                        />
                        {isMoreWaysOpen && (
                          <div
                            id={MORE_WAYS_TO_SIGN_IN_OPTIONS_ID}
                            className="mt-3 space-y-3"
                          >
                            <SignInOptionLink
                              to={new Route("/accounts/sso")}
                              id="sso-login"
                              dataTestId="sso-login"
                              icon={IconProp.ShieldCheck}
                              title={t("login.signInWithSso")}
                            />
                            {/*
                             * A sign-in link emailed to the account, where
                             * this server takes them (Common/Types/Accounts/
                             * MagicLink): the address, then the link, on a
                             * page of its own.
                             */}
                            {isMagicLinkLoginOffered ? (
                              <SignInOptionLink
                                to={new Route(`/accounts/${MAGIC_LINK_ROUTE}`)}
                                id={MAGIC_LINK_SIGN_IN_OPTION_TEST_ID}
                                dataTestId={MAGIC_LINK_SIGN_IN_OPTION_TEST_ID}
                                icon={IconProp.Email}
                                title={t("login.emailSignInLink")}
                              />
                            ) : (
                              <></>
                            )}
                          </div>
                        )}
                      </div>
                    }
                  />
                </fieldset>

                {/*
                 * THE PASSKEY OPTION: the last of the other ways in, a button
                 * like the single sign-on one above it, not a panel over the
                 * form. Outside the fieldset above on purpose: the fieldset is
                 * disabled while a passkey attempt runs, and this button, its
                 * words saying what the attempt waits for, and its Cancel have
                 * to stay at full strength.
                 *
                 * Everything an attempt says - the device prompt, a cancel, a
                 * timeout, an error - appears right here, under the control
                 * that was clicked. "New to passkeys?" appears with those
                 * messages: it is for somebody whose attempt did not sign them
                 * in, typically because they have no passkey yet, and nobody
                 * else needs it on the page.
                 *
                 * A browser that cannot use passkeys (no WebAuthn, or a page
                 * not served over HTTPS) still shows the option, and says why
                 * it cannot work here when it is clicked: somebody whose only
                 * way in is a passkey learns to switch browsers, and nobody
                 * else reads a sentence about it on every visit. Once it has
                 * said so, it is drawn as unavailable (isPasskeyUnavailable).
                 */}
                {/*
                 * Not on the master admins' page, which is the password form
                 * alone: a passkey is no SSO either, and the page is their way
                 * in when the rest are closed.
                 */}
                {!isMasterAdminPasswordPage && isMoreWaysOpen && (
                  <div
                    className="mt-3 text-center text-sm"
                    data-testid="passkey-option"
                  >
                    <button
                      type="button"
                      id="passkey-login"
                      data-testid="passkey-login"
                      disabled={isPasskeyLoading || isPasswordLoading}
                      /*
                       * Not `disabled`: the option keeps the focus it was given
                       * when it explained itself.
                       */
                      aria-disabled={isPasskeyUnavailable || undefined}
                      onClick={() => {
                        if (!isPasskeyUnavailable) {
                          void signInWithPasskey();
                        }
                      }}
                      className={getSignInOptionClassName(passkeyOptionState)}
                    >
                      <SignInOptionLabel
                        icon={
                          <Icon
                            icon={
                              isPasskeyLoading
                                ? IconProp.Spinner
                                : IconProp.Fingerprint
                            }
                            className={`${SIGN_IN_OPTION_ICON_CLASS}${
                              isPasskeyLoading ? " animate-spin" : ""
                            }`}
                            data-testid={
                              isPasskeyLoading
                                ? "passkey-login-spinner"
                                : "passkey-login-fingerprint"
                            }
                          />
                        }
                        title={t(
                          passkeyStageText
                            ? passkeyStageText.option
                            : isPasskeySupported &&
                                (passkeyError || passkeyNotice)
                              ? "login.passkey.tryAgain"
                              : "login.passkey.signIn",
                        )}
                      />
                    </button>
                    <div role="status" aria-live="polite" aria-atomic="true">
                      {passkeyStageText && (
                        /*
                         * Only the device prompt needs a line of its own; while
                         * preparing and verifying, the button already says the
                         * same words, so the line is there for screen readers.
                         */
                        <p
                          className={
                            passkeyStage === "prompt"
                              ? "mt-2 text-balance text-gray-600"
                              : "sr-only"
                          }
                        >
                          {t(passkeyStageText.status)}
                        </p>
                      )}
                      {passkeyNotice && (
                        <p
                          className="mt-2 text-balance text-gray-600"
                          data-testid="passkey-notice"
                        >
                          {t(passkeyNotice)}
                        </p>
                      )}
                    </div>
                    {(passkeyStage === "preparing" ||
                      passkeyStage === "prompt") && (
                      <button
                        type="button"
                        data-testid="cancel-passkey-login"
                        onClick={cancelPasskeySignIn}
                        className={`mt-2 text-gray-500 hover:text-gray-700 hover:underline ${QUIET_CONTROL_FOCUS}`}
                      >
                        {t("common.cancel")}
                      </button>
                    )}
                    {passkeyError && (
                      /*
                       * The same alert the form shows at the top of the card for
                       * a wrong password: one look for "that did not work",
                       * wherever it happened.
                       */
                      <Alert
                        type={AlertType.DANGER}
                        title={passkeyError}
                        className="mt-3 text-start"
                        dataTestId="passkey-error"
                      />
                    )}
                    {isPasskeySupported &&
                      !isPasskeyLoading &&
                      (passkeyNotice || passkeyError) && (
                        <details
                          className="mt-2 text-gray-600"
                          data-testid="passkey-help"
                        >
                          <summary
                            className={`mx-auto w-fit cursor-pointer text-indigo-500 hover:text-indigo-900 hover:underline ${QUIET_CONTROL_FOCUS}`}
                          >
                            {t("login.passkey.helpTitle")}
                          </summary>
                          <p className="mt-2 rounded-lg bg-gray-50 px-3 py-2 text-start leading-6">
                            {t("login.passkey.help")}
                          </p>
                        </details>
                      )}
                  </div>
                )}
              </>
            )}

          {!pendingLogin &&
            showTwoFactorAuth &&
            !selectedTotpAuth &&
            !selectedWebAuthn &&
            !isUsingBackupCode && (
              <div className="space-y-4">
                {twoFactorMethods.map(
                  (method: TwoFactorMethod, index: number) => {
                    return (
                      <button
                        type="button"
                        key={index}
                        data-testid="two-factor-method"
                        className="block w-full cursor-pointer rounded-lg border border-gray-300 p-4 text-left hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                        onClick={() => {
                          if (method.type === "totp") {
                            setSelectedTotpAuth(method.item as UserTotpAuth);
                          } else {
                            setSelectedWebAuthn(method.item as UserWebAuthn);
                          }
                        }}
                      >
                        <span className="block font-medium">
                          {(method.item as any).name}
                        </span>
                        <span className="block text-sm text-gray-500">
                          {method.type === "totp"
                            ? t("login.twoFactor.authenticatorApp")
                            : t("login.twoFactor.securityKey")}
                        </span>
                      </button>
                    );
                  },
                )}

                {/*
                 * The recovery link used to live here, gated on the account
                 * having codes. It now lives in the footer below, ungated, so
                 * that it is on the code-entry screen and the security-key
                 * screen too -- see the note there.
                 */}
              </div>
            )}

          {/*
           * THE DEAD END, AND WHAT REPLACED IT.
           *
           * A user who cannot reach their second factor and has no recovery
           * codes used to be shown nothing whatsoever -- the recovery link was
           * hidden from them, and the text explaining what to do instead was
           * never written. They were left on a screen listing the one method
           * they had just told us they could not use.
           *
           * The route out of that is real and has existed all along: an
           * administrator can reset two factor auth on the account, after
           * which the next sign-in enrols a fresh factor. The only thing
           * missing was saying so, to the one person who needs to hear it.
           */}
          {!pendingLogin &&
            showTwoFactorAuth &&
            isUsingBackupCode &&
            isKnownToHaveNoBackupCodes && (
              <div className="space-y-4" data-testid="no-backup-codes">
                <div className="rounded-md bg-yellow-50 p-4 text-sm text-yellow-800">
                  <span className="font-medium">
                    {t("login.twoFactor.noBackupCodesStrong")}
                  </span>{" "}
                  {t("login.twoFactor.noBackupCodes")}
                </div>

                <p className="text-sm text-gray-600">
                  {t("login.twoFactor.noBackupCodesInstruction")}
                </p>
              </div>
            )}

          {!pendingLogin &&
            showTwoFactorAuth &&
            isUsingBackupCode &&
            !isKnownToHaveNoBackupCodes && (
              <div className="space-y-4">
                <p className="text-sm text-gray-600">
                  {t("login.twoFactor.backupCodeInstruction")}
                </p>

                <BasicForm
                  id="two-factor-backup-code-form"
                  name="Two Factor Backup Code"
                  fields={[
                    {
                      field: {
                        backupCode: true,
                      },
                      title: t("login.twoFactor.backupCodeFieldTitle"),
                      description: t(
                        "login.twoFactor.backupCodeFieldDescription",
                      ),
                      required: true,
                      dataTestId: "backup-code",
                      fieldType: FormFieldSchemaType.Text,
                      disableSpellCheck: true,
                    },
                  ]}
                  submitButtonText={t("login.submitButton")}
                  maxPrimaryButtonWidth={true}
                  isLoading={isTwoFactorAuthLoading}
                  error={twofactorAuthError}
                  onSubmit={async (data: JSONObject) => {
                    setIsTwoFactorAuthLoading(true);
                    setTwoFactorAuthError("");

                    try {
                      /*
                       * `initialValues` still holds the email and password from
                       * a moment ago: there is no session to authenticate this
                       * with, and the server re-checks both before it looks at
                       * the code -- exactly as the TOTP challenge above does.
                       *
                       * The code is sent as typed. Hyphens, spacing and case are
                       * normalized server-side, so nothing here has to guess at
                       * the formatting the user's password manager pasted in.
                       */
                      const result:
                        | HTTPErrorResponse
                        | HTTPResponse<JSONObject> = await API.post({
                        url: VERIFY_BACKUP_CODE_API_URL,
                        data: {
                          data: {
                            ...initialValues,
                            backupCode: data["backupCode"] as string,
                          },
                        },
                      });

                      if (result instanceof HTTPErrorResponse) {
                        throw result;
                      }

                      const user: User = User.fromJSON(
                        result["data"] as JSONObject,
                        User,
                      ) as User;
                      const miscData: JSONObject = getMiscData(result);

                      /*
                       * The code they just typed is gone -- single use is the
                       * whole point of it -- so the count the challenge reported
                       * is now one too high. Signing in WITH a recovery code and
                       * having none left afterwards is the clearest "you are one
                       * lost phone from a support ticket" moment this page has,
                       * and passing the stale count would sail straight past it:
                       * this screen is only reachable when the count was above
                       * zero, so the flag would always be false here.
                       *
                       * Unknown stays unknown. A count the server could not read
                       * must not become a claim that the account has nothing.
                       */
                      completeTwoFactorLogin(
                        user,
                        miscData,
                        backupCodeCount !== null && backupCodeCount <= 1,
                      );
                    } catch (error) {
                      setTwoFactorAuthError(
                        API.getFriendlyErrorMessage(error as Error),
                      );
                    }

                    setIsTwoFactorAuthLoading(false);
                  }}
                />
              </div>
            )}

          {!pendingLogin &&
            showTwoFactorAuth &&
            selectedWebAuthn &&
            !isUsingBackupCode && (
              <div className="text-center">
                <div className="text-lg font-medium mb-4">
                  {t("login.twoFactor.authenticatingWithSecurityKey")}
                </div>
                <div className="text-sm text-gray-500 mb-4">
                  {t("login.twoFactor.securityKeyInstructions")}
                </div>
                {isTwoFactorAuthLoading && <ComponentLoader />}
                {twofactorAuthError && (
                  <ErrorMessage message={twofactorAuthError} />
                )}
              </div>
            )}

          {!pendingLogin &&
            showTwoFactorAuth &&
            selectedTotpAuth &&
            !isUsingBackupCode && (
              <BasicForm
                id="two-factor-auth-form"
                name="Two Factor Auth"
                fields={[
                  {
                    field: {
                      code: true,
                    },
                    title: t("common.code"),
                    description: t("login.twoFactor.codeFieldDescription"),
                    required: true,
                    dataTestId: "code",
                    fieldType: FormFieldSchemaType.CustomComponent,
                    getCustomElement: (
                      values: FormValues<JSONObject>,
                      customProps: CustomElementProps,
                    ) => {
                      return (
                        <OtpCodeInput
                          value={(values["code"] as string) || ""}
                          dataTestId="code"
                          autoFocus={true}
                          disabled={isTwoFactorAuthLoading}
                          error={customProps.error}
                          ariaLabelledby={customProps.ariaLabelledby}
                          ariaDescribedby={customProps.ariaDescribedby}
                          onChange={(value: string) => {
                            customProps.onChange?.(value);
                          }}
                          onComplete={() => {
                            customProps.onEnterPress?.();
                          }}
                          onEnterPress={customProps.onEnterPress}
                          onBlur={customProps.onBlur}
                        />
                      );
                    },
                  },
                ]}
                submitButtonText={t("login.submitButton")}
                maxPrimaryButtonWidth={true}
                isLoading={isTwoFactorAuthLoading}
                error={twofactorAuthError}
                onSubmit={async (data: JSONObject) => {
                  if (isSubmittingTwoFactorRef.current) {
                    return;
                  }
                  isSubmittingTwoFactorRef.current = true;
                  setIsTwoFactorAuthLoading(true);
                  setTwoFactorAuthError("");

                  try {
                    const code: string = data["code"] as string;
                    const twoFactorAuthId: string =
                      selectedTotpAuth!.id?.toString() as string;

                    const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
                      await API.post({
                        url: VERIFY_TOTP_AUTH_API_URL,
                        data: {
                          data: {
                            ...initialValues,
                            code: code,
                            twoFactorAuthId: twoFactorAuthId,
                          },
                        },
                      });

                    if (result instanceof HTTPErrorResponse) {
                      throw result;
                    }

                    const user: User = User.fromJSON(
                      result["data"] as JSONObject,
                      User,
                    ) as User;
                    const miscData: JSONObject = getMiscData(result);

                    completeTwoFactorLogin(
                      user as User,
                      miscData,
                      isKnownToHaveNoBackupCodes,
                    );
                  } catch (error) {
                    setTwoFactorAuthError(
                      API.getFriendlyErrorMessage(error as Error),
                    );
                  } finally {
                    isSubmittingTwoFactorRef.current = false;
                    setIsTwoFactorAuthLoading(false);
                  }
                }}
              />
            )}

          {/*
           * THE CHOICE OF SECOND STEP (#9764), as the profile's own setup
           * offers it: an authenticator app or a security key, one tap
           * each, then Continue. Drawn only where this browser can register
           * a key; elsewhere the app's QR code is all there is to show.
           */}
          {!pendingLogin &&
            !showTwoFactorAuth &&
            totpEnrolment &&
            enrolmentChoice === null && (
              <div className="space-y-4">
                <p className="text-sm text-gray-600">
                  {t("login.twoFactorEnrolment.chooseInstruction")}
                </p>

                <CardSelect
                  dataTestId="enrolment-choice"
                  layout="list"
                  value={pickedEnrolmentChoice}
                  onChange={(value: string) => {
                    setPickedEnrolmentChoice(
                      value as SecondStepEnrolmentChoice,
                    );
                  }}
                  options={[
                    {
                      value: SecondStepEnrolmentChoice.AuthenticatorApp,
                      title: t("login.twoFactorEnrolment.authenticatorApp"),
                      description: t(
                        "login.twoFactorEnrolment.authenticatorAppDescription",
                      ),
                      icon: IconProp.DevicePhoneMobile,
                      // In the reader's language already (t).
                      isUserContent: true,
                    },
                    {
                      value: SecondStepEnrolmentChoice.SecurityKey,
                      title: t("login.twoFactorEnrolment.securityKey"),
                      description: t(
                        "login.twoFactorEnrolment.securityKeyDescription",
                      ),
                      icon: IconProp.Key,
                      isUserContent: true,
                    },
                  ]}
                />

                <Button
                  title={t("login.twoFactorEnrolment.continue")}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.PRIMARY}
                  dataTestId="enrolment-choice-continue"
                  style={BACKUP_CODES_ACTION_STYLE}
                  onClick={() => {
                    setTwoFactorAuthError("");
                    setEnrolmentChoice(pickedEnrolmentChoice);
                  }}
                />
              </div>
            )}

          {/*
           * A SECURITY KEY (#9764): one button that opens the browser's
           * prompt - a USB or NFC key, or this device's fingerprint, face or
           * screen lock - and signs in once the key is registered. On a
           * phone the prompt is the phone's own: the page only asks for one
           * tap.
           */}
          {!pendingLogin &&
            !showTwoFactorAuth &&
            totpEnrolment &&
            enrolmentChoice === SecondStepEnrolmentChoice.SecurityKey && (
              <div className="space-y-4">
                <p className="text-sm text-gray-600">
                  {t("login.twoFactorEnrolment.securityKeyInstruction")}
                </p>

                {twofactorAuthError ? (
                  <ErrorMessage message={twofactorAuthError} />
                ) : (
                  <></>
                )}

                <Button
                  title={
                    isRegisteringSecurityKey
                      ? t("login.twoFactorEnrolment.securityKeyWaiting")
                      : t("login.twoFactorEnrolment.securityKeyButton")
                  }
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.PRIMARY}
                  icon={IconProp.Key}
                  dataTestId="enrolment-security-key"
                  style={BACKUP_CODES_ACTION_STYLE}
                  isLoading={isRegisteringSecurityKey}
                  disabled={isRegisteringSecurityKey}
                  onClick={() => {
                    void registerSecurityKey();
                  }}
                />
              </div>
            )}

          {!pendingLogin &&
            !showTwoFactorAuth &&
            totpEnrolment &&
            enrolmentChoice === SecondStepEnrolmentChoice.AuthenticatorApp && (
              <div className="space-y-4">
                <p className="text-sm text-gray-600">
                  {t("login.twoFactorEnrolment.scanInstruction")}
                </p>

                {/*
                 * Rendered as a plain element, deliberately NOT as a `required`
                 * CustomComponent field of the form below. A QR code collects
                 * nothing, so making it a field means inventing a fake value to
                 * keep validation happy -- and a form whose validity depends on
                 * a decoration is a form that fails for reasons nobody can see.
                 *
                 * The code AND its setup key (issue #6638): every QR code once
                 * failed to draw, and this screen had nothing else, so somebody
                 * whose administrator requires two factor auth could not finish
                 * signing in. Whoever cannot scan - or is shown no code - types
                 * the key in instead.
                 */}
                <AuthenticatorAppSetupCode
                  otpUrl={totpEnrolment.twoFactorOtpUrl}
                />

                <BasicForm
                  id="two-factor-enrolment-form"
                  name="Two Factor Auth Enrolment"
                  fields={[
                    {
                      field: {
                        code: true,
                      },
                      title: t("common.code"),
                      description: t(
                        "login.twoFactorEnrolment.codeFieldDescription",
                      ),
                      required: true,
                      dataTestId: "enrolment-code",
                      fieldType: FormFieldSchemaType.CustomComponent,
                      getCustomElement: (
                        values: FormValues<JSONObject>,
                        customProps: CustomElementProps,
                      ) => {
                        return (
                          <OtpCodeInput
                            value={(values["code"] as string) || ""}
                            dataTestId="enrolment-code"
                            autoFocus={true}
                            disabled={isTwoFactorAuthLoading}
                            error={customProps.error}
                            ariaLabelledby={customProps.ariaLabelledby}
                            ariaDescribedby={customProps.ariaDescribedby}
                            onChange={(value: string) => {
                              customProps.onChange?.(value);
                            }}
                            onComplete={() => {
                              customProps.onEnterPress?.();
                            }}
                            onEnterPress={customProps.onEnterPress}
                            onBlur={customProps.onBlur}
                          />
                        );
                      },
                    },
                  ]}
                  submitButtonText={t("login.twoFactorEnrolment.submitButton")}
                  maxPrimaryButtonWidth={true}
                  isLoading={isTwoFactorAuthLoading}
                  error={twofactorAuthError}
                  onSubmit={async (data: JSONObject) => {
                    if (isSubmittingTwoFactorRef.current) {
                      return;
                    }
                    isSubmittingTwoFactorRef.current = true;
                    setIsTwoFactorAuthLoading(true);
                    setTwoFactorAuthError("");

                    try {
                      /*
                       * `initialValues` still holds the email and password the
                       * user submitted a moment ago, because there is no session
                       * to authenticate this request with -- the server issues
                       * one only if the code below verifies. It re-checks the
                       * password and the email verification exactly as /login
                       * did.
                       */
                      const result:
                        | HTTPErrorResponse
                        | HTTPResponse<JSONObject> = await API.post({
                        url: VERIFY_TOTP_ENROLMENT_API_URL,
                        data: {
                          data: {
                            ...initialValues,
                            code: data["code"] as string,
                            twoFactorAuthId: totpEnrolment.twoFactorAuthId,
                          },
                        },
                      });

                      if (result instanceof HTTPErrorResponse) {
                        throw result;
                      }

                      const user: User = User.fromJSON(
                        result["data"] as JSONObject,
                        User,
                      ) as User;

                      /*
                       * The misc bag is read here now, where it used to be
                       * discarded with a literal `{}`. It carries the recovery
                       * codes the server minted behind this enrolment, and that
                       * response is the only copy of them there will ever be --
                       * dropping it would sign the user in with ten codes on
                       * their account that nobody has ever seen.
                       */
                      const enrolmentMiscData: JSONObject = getMiscData(result);

                      /*
                       * The challenge response never happened on this path --
                       * /login answered with a QR code -- so there is no count to
                       * read and `backupCodeCount` is still null. The server says
                       * it directly instead: `hasBackupCodes` is sent only when
                       * the enrolment found a set already on the account and so
                       * minted none. Its absence therefore means the account
                       * genuinely has nothing to fall back on, whether that is
                       * because the codes are in this response or because minting
                       * them failed.
                       */
                      completeTwoFactorLogin(
                        user,
                        enrolmentMiscData,
                        enrolmentMiscData["hasBackupCodes"] !== true,
                      );
                    } catch (error) {
                      setTwoFactorAuthError(
                        API.getFriendlyErrorMessage(error as Error),
                      );
                    } finally {
                      isSubmittingTwoFactorRef.current = false;
                      setIsTwoFactorAuthLoading(false);
                    }
                  }}
                />
              </div>
            )}
        </div>
        <div className="mt-6 sm:mt-10 space-y-2 text-center">
          {/*
           * `!showTwoFactorAuth` as well as the three screen flags. Somebody
           * standing at a two factor challenge has an account -- offering them
           * "Don't have an account? Register." was, until the link below
           * existed, the ONLY other thing on the screen for a user who had
           * just lost their phone.
           */}
          {!pendingLogin &&
            !showTwoFactorAuth &&
            !selectedTotpAuth &&
            !selectedWebAuthn &&
            !totpEnrolment &&
            !isUsingBackupCode &&
            !isMasterAdminPasswordPage &&
            !props.isMagicLinkSignIn && (
              <div className="text-muted mb-0 text-gray-500 text-sm sm:text-base">
                {t("login.noAccountPrompt")}{" "}
                <Link
                  to={new Route("/accounts/register")}
                  className="text-indigo-500 hover:text-indigo-900 cursor-pointer"
                >
                  {t("login.registerLink")}
                </Link>
              </div>
            )}

          {/*
           * The way back from the page a sign-in link opens, to every other
           * way of signing in.
           */}
          {!pendingLogin &&
            !showTwoFactorAuth &&
            !totpEnrolment &&
            props.isMagicLinkSignIn && (
              <div className="text-muted mb-0 text-gray-500 text-sm sm:text-base">
                <Link
                  to={new Route("/accounts/login")}
                  className="text-indigo-500 hover:text-indigo-900 cursor-pointer"
                >
                  {t("login.magicLink.backToSignIn")}
                </Link>
              </div>
            )}

          {/*
           * THE LINK THE ISSUE WAS FILED ABOUT.
           *
           * Rendered under EVERY two factor challenge screen -- the method
           * picker, the code entry and the security key -- and rendered
           * whether or not the account has any codes to spend. Both of those
           * are corrections.
           *
           * It used to live inside the method picker only, so the screen the
           * issue actually named (code entry) never carried it: a user staring
           * at a box asking for a code they cannot produce was offered nothing
           * but "select a different method", which returns them to a list of
           * the methods they already cannot use.
           *
           * And it used to be hidden from accounts with no codes, which -- for
           * as long as nothing minted codes at setup time -- meant hidden from
           * essentially everybody. What is behind it for those accounts is not
           * a form that refuses them; it is the sentence naming who can reset
           * their two factor auth, which is the only true answer to their
           * question and one nothing in the product was saying.
           */}
          {!pendingLogin && showTwoFactorAuth && !isUsingBackupCode && (
            <div className="text-muted mb-0 text-gray-500">
              <Link
                onClick={() => {
                  setIsUsingBackupCode(true);
                  setTwoFactorAuthError("");
                }}
                className="text-indigo-500 hover:text-indigo-900 cursor-pointer"
              >
                {/*
                 * "Authenticator" is the wrong noun for somebody whose
                 * hardware key is the thing that is gone, and an affordance a
                 * locked-out user does not recognise as addressed to them is
                 * the same failure the issue was filed about.
                 */}
                {selectedWebAuthn
                  ? t("login.twoFactor.lostAccessSecurityKey")
                  : t("login.twoFactor.lostAccess")}
              </Link>
            </div>
          )}

          {!pendingLogin &&
          (isUsingBackupCode ||
            (totpAuthList.length + webAuthnList.length > 1 &&
              (selectedTotpAuth || selectedWebAuthn))) ? (
            <div className="text-muted mb-0 text-gray-500">
              <Link
                onClick={() => {
                  const isSingleTotpOnly: boolean =
                    totpAuthList.length === 1 && webAuthnList.length === 0;
                  setSelectedTotpAuth(
                    isSingleTotpOnly ? totpAuthList[0] : undefined,
                  );
                  setSelectedWebAuthn(undefined);

                  /*
                   * Cleared alongside the two selections so this one link
                   * returns the user to the method picker (or directly back
                   * to their lone authenticator code input when they only
                   * have one TOTP method). Leaving it set would strand
                   * somebody who opened the backup code form by mistake.
                   */
                  setIsUsingBackupCode(false);
                  setTwoFactorAuthError("");
                }}
                className="text-indigo-500 hover:text-indigo-900 cursor-pointer"
              >
                {t("login.twoFactor.selectDifferentMethod")}
              </Link>
            </div>
          ) : (
            <></>
          )}

          {/*
           * Without this the enrolment screen is a dead end: the login form is
           * hidden, the register prompt is hidden, and somebody who typed the
           * wrong address has nowhere to go but the browser's back button.
           *
           * It clears the submitted credentials as well as the enrolment,
           * because those are the email and password the next step would
           * re-submit -- leaving them behind would let the previous account's
           * password ride along into a fresh attempt.
           */}
          {/*
           * Back to the choice of second step (#9764), from either one -
           * somebody who picked a security key and has none to hand takes
           * the authenticator app instead. Not while a key's prompt is open.
           */}
          {!pendingLogin &&
          totpEnrolment &&
          enrolmentChoice !== null &&
          enrolmentChoices.length > 1 &&
          !isRegisteringSecurityKey ? (
            <div className="text-muted mb-0 text-gray-500">
              <Link
                onClick={() => {
                  setEnrolmentChoice(null);
                  setTwoFactorAuthError("");
                }}
                className="text-indigo-500 hover:text-indigo-900 cursor-pointer"
                dataTestId="enrolment-choose-another-way"
              >
                {t("login.twoFactorEnrolment.chooseAnotherWay")}
              </Link>
            </div>
          ) : (
            <></>
          )}

          {!pendingLogin && totpEnrolment ? (
            <div className="text-muted mb-0 text-gray-500">
              <Link
                onClick={() => {
                  setTotpEnrolment(undefined);
                  setEnrolmentChoice(null);
                  setTwoFactorAuthError("");
                  setInitialValues({});
                }}
                className="text-indigo-500 hover:text-indigo-900 cursor-pointer"
              >
                {t("login.twoFactorEnrolment.backToSignIn")}
              </Link>
            </div>
          ) : (
            <></>
          )}
        </div>
      </div>
    </div>
  );
};

export default LoginPage;
