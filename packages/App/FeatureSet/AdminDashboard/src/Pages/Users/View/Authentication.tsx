import AdminModelAPI from "../../../Utils/ModelAPI";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import UserAuthenticationStatus from "Common/Types/UserAuthenticationStatus";
import TwoFactorAuthStatus from "Common/Types/TwoFactorAuthStatus";
import {
  CLEAR_LOCAL_SIGN_IN_ACTION,
  ClearLocalSignInAnswer,
  hasLocalSignInSettings,
  readClearLocalSignInAnswer,
} from "Common/Types/SSO/LocalSignInClearing";
import { SsoManagedBy } from "Common/Types/SSO/SsoManagedSignIn";
import Checkbox from "Common/UI/Components/Checkbox/Checkbox";
import UserUtil from "Common/UI/Utils/User";
import { Translator } from "Common/Types/Translator";
import IconProp from "Common/Types/Icon/IconProp";
import User from "Common/Models/DatabaseModels/User";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import { getNewPasswordFields } from "Common/UI/Components/PasswordRequirements/NewPasswordFields";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelPage from "Common/UI/Components/Page/ModelPage";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { APP_API_URL } from "Common/UI/Config";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import SideMenuComponent from "./SideMenu";
import { formatReaderNumber } from "Common/Types/DateLanguage";

/*
 * The values BasicForm hands back on submit. `password` is typed loosely on
 * purpose: BasicForm wraps every FormFieldSchemaType.Password value in a
 * HashedString before calling onSubmit (it does that so ModelForm can post
 * one straight at a hashed column), so what arrives here is an object with a
 * toString(), not the string the operator typed.
 */
interface SetPasswordFormValues {
  password?: { toString: () => string } | string | undefined;
  confirmPassword?: { toString: () => string } | string | undefined;
}

/*
 * Master-admin actions on ONE user's credentials. These are not model writes:
 * each is a dedicated master-admin endpoint that also revokes the user's
 * sessions and emails them, so they go through API directly rather than
 * through AdminModelAPI. AdminModelAPI is still handed to ModelPage below,
 * which does read the User row (for the page title).
 */
const userAuthenticationRoute: (modelId: ObjectID, action: string) => URL = (
  modelId: ObjectID,
  action: string,
): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(
    `/user/${modelId.toString()}/${action}`,
  );
};

const UserAuthentication: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  const passwordRequirementsId: string = useId();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [status, setStatus] = useState<UserAuthenticationStatus | null>(null);
  const [isStatusLoading, setIsStatusLoading] = useState<boolean>(true);
  const [statusError, setStatusError] = useState<string>("");

  const [isSettingPassword, setIsSettingPassword] = useState<boolean>(false);
  const [setPasswordError, setSetPasswordError] = useState<string>("");
  const [setPasswordSuccess, setSetPasswordSuccess] = useState<string>("");

  const [showResetLinkModal, setShowResetLinkModal] = useState<boolean>(false);
  const [isSendingResetLink, setIsSendingResetLink] = useState<boolean>(false);
  const [resetLinkError, setResetLinkError] = useState<string>("");
  const [resetLinkSuccess, setResetLinkSuccess] = useState<string>("");

  /*
   * The three two-factor actions share one error/success pair and one loading
   * flag, because only one of them can be open at a time -- each is behind its
   * own confirmation modal. Separate state per action would let a stale
   * "requirement removed" banner sit under a fresh reset failure.
   */
  const [showRequireTwoFactorModal, setShowRequireTwoFactorModal] =
    useState<boolean>(false);
  const [showDoNotRequireTwoFactorModal, setShowDoNotRequireTwoFactorModal] =
    useState<boolean>(false);
  const [showResetTwoFactorModal, setShowResetTwoFactorModal] =
    useState<boolean>(false);
  const [isSavingTwoFactor, setIsSavingTwoFactor] = useState<boolean>(false);
  const [twoFactorError, setTwoFactorError] = useState<string>("");
  const [twoFactorSuccess, setTwoFactorSuccess] = useState<string>("");

  /*
   * Clear Sign-In Settings (#9762): one dialog, and for a master admin a
   * box to tick that says so first - their settings are cleared only when
   * asked for by name (isMasterAdminConfirmed).
   */
  const [showClearSignInModal, setShowClearSignInModal] =
    useState<boolean>(false);
  const [isMasterAdminConfirmed, setIsMasterAdminConfirmed] =
    useState<boolean>(false);
  const [isClearingSignIn, setIsClearingSignIn] = useState<boolean>(false);
  const [clearSignInError, setClearSignInError] = useState<string>("");
  const [clearSignInResult, setClearSignInResult] = useState<
    "cleared" | "alreadyCleared" | null
  >(null);

  // Their own settings are in User Profile, and never cleared from here.
  const isOwnAccount: boolean =
    UserUtil.getUserId().toString().toLowerCase() ===
    modelId.toString().toLowerCase();

  const loadStatus: () => Promise<void> = async (): Promise<void> => {
    setIsStatusLoading(true);
    setStatusError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: userAuthenticationRoute(modelId, "authentication-status"),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setStatus(response.data as unknown as UserAuthenticationStatus);
    } catch (err) {
      setStatusError(API.getFriendlyMessage(err));
    } finally {
      setIsStatusLoading(false);
    }
  };

  /*
   * Mount only, and deliberately NOT keyed on `modelId`. It is tempting to
   * list it, but Navigation.getLastParamAsObjectID() builds a brand new
   * ObjectID on every render, so any dependency array containing it -- or
   * containing a callback memoized on it -- compares unequal every time and
   * re-runs the effect forever. The id cannot change without remounting this
   * page anyway, since it comes from the URL this route matched.
   */
  useEffect(() => {
    loadStatus().catch(() => {
      // loadStatus already surfaces the failure through statusError.
    });
  }, []);

  const setPassword: (values: SetPasswordFormValues) => Promise<void> = async (
    values: SetPasswordFormValues,
  ): Promise<void> => {
    setIsSettingPassword(true);
    setSetPasswordError("");
    setSetPasswordSuccess("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: userAuthenticationRoute(modelId, "set-password"),
          data: {
            password: values.password ? values.password.toString() : "",
          },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setSetPasswordSuccess(t("pages.userAuthentication.setPasswordSuccess"));

      /*
       * Setting a password clears any outstanding reset link, so the status
       * card above is now stale in two ways at once.
       */
      await loadStatus();
    } catch (err) {
      setSetPasswordError(API.getFriendlyMessage(err));
    } finally {
      setIsSettingPassword(false);
    }
  };

  const sendPasswordResetLink: () => Promise<void> =
    async (): Promise<void> => {
      setIsSendingResetLink(true);
      setResetLinkError("");
      setResetLinkSuccess("");

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: userAuthenticationRoute(modelId, "send-password-reset-link"),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        const email: string = (response.data?.["email"] as string) || "";

        setResetLinkSuccess(
          email
            ? t("pages.userAuthentication.resetLinkSentTo", { email: email })
            : t("pages.userAuthentication.resetLinkSuccess"),
        );

        setShowResetLinkModal(false);

        await loadStatus();
      } catch (err) {
        setResetLinkError(API.getFriendlyMessage(err));
      } finally {
        setIsSendingResetLink(false);
      }
    };

  /*
   * Both two-factor writes reload the status afterwards. That is not a
   * cosmetic refresh: the tri-state label and BOTH buttons' disabled states
   * are read off it, so skipping it would leave "Require" greyed out on an
   * account whose requirement was just removed.
   */
  const setTwoFactorAuthRequired: (
    isRequired: boolean,
  ) => Promise<void> = async (isRequired: boolean): Promise<void> => {
    setIsSavingTwoFactor(true);
    setTwoFactorError("");
    setTwoFactorSuccess("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: userAuthenticationRoute(modelId, "set-two-factor-auth-required"),
          data: {
            isRequired: isRequired,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setTwoFactorSuccess(
        isRequired
          ? t("pages.userAuthentication.twoFactorRequireSuccess")
          : t("pages.userAuthentication.twoFactorDoNotRequireSuccess"),
      );

      setShowRequireTwoFactorModal(false);
      setShowDoNotRequireTwoFactorModal(false);

      await loadStatus();
    } catch (err) {
      setTwoFactorError(API.getFriendlyMessage(err));
    } finally {
      setIsSavingTwoFactor(false);
    }
  };

  const resetTwoFactorAuth: () => Promise<void> = async (): Promise<void> => {
    setIsSavingTwoFactor(true);
    setTwoFactorError("");
    setTwoFactorSuccess("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: userAuthenticationRoute(modelId, "reset-two-factor-auth"),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setTwoFactorSuccess(t("pages.userAuthentication.twoFactorResetSuccess"));

      setShowResetTwoFactorModal(false);

      await loadStatus();
    } catch (err) {
      setTwoFactorError(API.getFriendlyMessage(err));
    } finally {
      setIsSavingTwoFactor(false);
    }
  };

  /*
   * Clears their password, passkeys, security keys, authenticator apps,
   * backup codes and two factor authentication, then reads the status
   * again, including when another clear reached them first.
   */
  const clearSignIn: () => Promise<void> = async (): Promise<void> => {
    setIsClearingSignIn(true);
    setClearSignInError("");
    setClearSignInResult(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: userAuthenticationRoute(modelId, CLEAR_LOCAL_SIGN_IN_ACTION),
          data: {
            isMasterAdminConfirmed:
              status?.isMasterAdmin === true && isMasterAdminConfirmed,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const answer: ClearLocalSignInAnswer | null = readClearLocalSignInAnswer(
        response.data,
      );

      if (answer) {
        setClearSignInResult(
          hasLocalSignInSettings(answer.cleared) ? "cleared" : "alreadyCleared",
        );
      }

      setShowClearSignInModal(false);
      setIsMasterAdminConfirmed(false);

      await loadStatus();
    } catch (err) {
      setClearSignInError(API.getFriendlyMessage(err));
    } finally {
      setIsClearingSignIn(false);
    }
  };

  /*
   * What a password - set here, or chosen with a reset link - does for
   * somebody whose sign-in single sign-on manages (#9762): nothing, so the
   * cards that give one say so. Not for a master admin, whom SSO never
   * manages.
   */
  const ssoManagedWarning: string | null =
    status?.signInManagedBy === SsoManagedBy.Server
      ? t("pages.userAuthentication.ssoManagedByServerWarning")
      : status?.signInManagedBy === SsoManagedBy.Projects
        ? t("pages.userAuthentication.ssoManagedByProjectsWarning")
        : null;

  const yesNo: (value: boolean) => string = (value: boolean): string => {
    return value ? t("common.yes") : t("common.no");
  };

  /*
   * The one field on this page where a boolean would lie. "Two Factor Auth
   * Enabled: Yes" is true of an account an admin has just mandated and that
   * has nothing set up behind the mandate -- which is exactly the account an
   * operator is on this page to help, and exactly the one they would then walk
   * away from believing was fine.
   */
  const twoFactorStatusLabel: (
    twoFactorAuthStatus: TwoFactorAuthStatus,
  ) => string = (twoFactorAuthStatus: TwoFactorAuthStatus): string => {
    if (twoFactorAuthStatus === TwoFactorAuthStatus.EnabledConfigured) {
      return t("pages.userAuthentication.twoFactorStatusConfigured");
    }

    if (twoFactorAuthStatus === TwoFactorAuthStatus.EnabledPendingSetup) {
      return t("pages.userAuthentication.twoFactorStatusPendingSetup");
    }

    return t("pages.userAuthentication.twoFactorStatusNotEnabled");
  };

  return (
    <ModelPage<User>
      modelId={modelId}
      modelNameField="email"
      modelType={User}
      modelAPI={AdminModelAPI}
      title={t("pages.userView.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.users"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.USERS] as Route),
        },
        {
          title: t("breadcrumbs.user"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.USER_VIEW] as Route,
            {
              modelId: modelId,
            },
          ),
        },
        {
          title: t("breadcrumbs.authentication"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.USER_AUTHENTICATION] as Route,
            {
              modelId: modelId,
            },
          ),
        },
      ]}
      sideMenu={<SideMenuComponent modelId={modelId} />}
    >
      <div>
        <Card
          title={t("pages.userAuthentication.statusCardTitle")}
          description={t("pages.userAuthentication.statusCardDescription")}
          buttons={[
            {
              title: t("pages.userAuthentication.refreshButton"),
              icon: IconProp.Refresh,
              buttonStyle: ButtonStyleType.NORMAL,
              isLoading: isStatusLoading,
              onClick: () => {
                loadStatus().catch(() => {
                  // Surfaced through statusError.
                });
              },
            },
          ]}
        >
          <div className="mt-3">
            {statusError ? (
              <Alert type={AlertType.DANGER} title={statusError} />
            ) : (
              <></>
            )}

            {!statusError && isStatusLoading && !status ? (
              <DetailListSkeleton fields={3} />
            ) : (
              <></>
            )}

            {!statusError && status ? (
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                <div>
                  <p className="text-sm font-medium text-gray-500">
                    {t("pages.userAuthentication.hasPasswordLabel")}
                  </p>
                  <p className="text-sm text-gray-900">
                    {yesNo(status.hasPassword)}
                  </p>
                </div>
                <div>
                  <p className="text-sm font-medium text-gray-500">
                    {t("pages.userAuthentication.emailVerifiedLabel")}
                  </p>
                  <p className="text-sm text-gray-900">
                    {yesNo(status.isEmailVerified)}
                  </p>
                </div>
                <div>
                  <p className="text-sm font-medium text-gray-500">
                    {t("pages.userAuthentication.twoFactorLabel")}
                  </p>
                  <p className="text-sm text-gray-900">
                    {twoFactorStatusLabel(status.twoFactorAuthStatus)}
                  </p>
                </div>
                <div>
                  <p className="text-sm font-medium text-gray-500">
                    {t("pages.userAuthentication.twoFactorMethodCountLabel")}
                  </p>
                  <p className="text-sm text-gray-900">
                    {formatReaderNumber(
                      status.verifiedTwoFactorAuthMethodCount,
                    )}
                  </p>
                </div>
                <div>
                  <p className="text-sm font-medium text-gray-500">
                    {t("pages.userAuthentication.backupCodeCountLabel")}
                  </p>
                  {/*
                   * Reported next to the method count, never folded into it.
                   * This is the number that decides whether the operator
                   * looking at a lost-phone ticket needs the reset button at
                   * all: a user with codes left can get back in on their own,
                   * and a reset would sign them out everywhere for nothing.
                   */}
                  <p className="text-sm text-gray-900">
                    {formatReaderNumber(status.unusedTwoFactorBackupCodeCount)}
                  </p>
                </div>
                <div>
                  <p className="text-sm font-medium text-gray-500">
                    {t("pages.userAuthentication.pendingResetLinkLabel")}
                  </p>
                  <p className="text-sm text-gray-900">
                    {yesNo(status.hasPendingPasswordResetLink)}
                  </p>
                </div>
              </div>
            ) : (
              <></>
            )}
          </div>
        </Card>

        <Card
          title={t("pages.userAuthentication.twoFactorCardTitle")}
          description={t("pages.userAuthentication.twoFactorCardDescription")}
          buttons={[
            {
              title: t("pages.userAuthentication.twoFactorRequireButton"),
              icon: IconProp.ShieldCheck,
              buttonStyle: ButtonStyleType.NORMAL,
              /*
               * Disabled rather than hidden, with the reason on hover. A
               * button that vanishes when it would be a no-op reads as a
               * missing feature; one that explains itself reads as a
               * finished state.
               */
              disabled: status?.isTwoFactorAuthEnabled === true,
              tooltip:
                status?.isTwoFactorAuthEnabled === true
                  ? t(
                      "pages.userAuthentication.twoFactorAlreadyRequiredTooltip",
                    )
                  : undefined,
              onClick: () => {
                setTwoFactorError("");
                setTwoFactorSuccess("");
                setShowRequireTwoFactorModal(true);
              },
            },
            {
              title: t("pages.userAuthentication.twoFactorDoNotRequireButton"),
              icon: IconProp.LockOpen,
              buttonStyle: ButtonStyleType.NORMAL,
              disabled: status?.isTwoFactorAuthEnabled === false,
              tooltip:
                status?.isTwoFactorAuthEnabled === false
                  ? t("pages.userAuthentication.twoFactorNotRequiredTooltip")
                  : undefined,
              onClick: () => {
                setTwoFactorError("");
                setTwoFactorSuccess("");
                setShowDoNotRequireTwoFactorModal(true);
              },
            },
            {
              title: t("pages.userAuthentication.twoFactorResetButton"),
              icon: IconProp.ShieldExclamation,
              buttonStyle: ButtonStyleType.DANGER,
              /*
               * Never disabled, because an operator helping a locked-out user
               * does not necessarily know what that user has set up -- and the
               * count above can be stale by the time they click.
               *
               * Not because it is free: a reset ALWAYS revokes the user's
               * sessions, even when there was nothing to delete. The
               * confirmation modal says so, which is why this button can
               * afford to stay live.
               */
              onClick: () => {
                setTwoFactorError("");
                setTwoFactorSuccess("");
                setShowResetTwoFactorModal(true);
              },
            },
          ]}
        >
          <div className="mt-3">
            {twoFactorSuccess ? (
              <Alert type={AlertType.SUCCESS} title={twoFactorSuccess} />
            ) : (
              <></>
            )}

            {twoFactorError &&
            !showRequireTwoFactorModal &&
            !showDoNotRequireTwoFactorModal &&
            !showResetTwoFactorModal ? (
              <Alert type={AlertType.DANGER} title={twoFactorError} />
            ) : (
              <></>
            )}
          </div>
        </Card>

        <Card
          title={t("pages.userAuthentication.setPasswordCardTitle")}
          description={t("pages.userAuthentication.setPasswordCardDescription")}
        >
          <div className="mt-3">
            {ssoManagedWarning ? (
              <Alert
                type={AlertType.WARNING}
                title={ssoManagedWarning}
                className="mb-5"
                dataTestId="set-password-sso-managed-warning"
              />
            ) : (
              <></>
            )}

            {setPasswordSuccess ? (
              <Alert
                type={AlertType.SUCCESS}
                title={setPasswordSuccess}
                className="mb-5"
              />
            ) : (
              <></>
            )}

            <BasicForm
              id="set-user-password-form"
              name="Set User Password"
              initialValues={{}}
              showAsColumns={1}
              fields={getNewPasswordFields<SetPasswordFormValues>({
                translator: translator,
                requirementsId: passwordRequirementsId,
                passwordTitle: t("pages.userAuthentication.newPasswordLabel"),
                confirmPasswordTitle: t(
                  "pages.userAuthentication.confirmPasswordLabel",
                ),
                // Somebody else's password: no password manager saves it as the admin's.
                isOwnPassword: false,
              })}
              submitButtonText={t("pages.userAuthentication.setPasswordButton")}
              submitButtonStyleType={ButtonStyleType.DANGER}
              isLoading={isSettingPassword}
              error={setPasswordError || undefined}
              onSubmit={(values: SetPasswordFormValues) => {
                setPassword(values).catch(() => {
                  // Surfaced through setPasswordError.
                });
              }}
              footer={<></>}
            />
          </div>
        </Card>

        <Card
          title={t("pages.userAuthentication.resetLinkCardTitle")}
          description={t("pages.userAuthentication.resetLinkCardDescription")}
          buttons={[
            {
              title: t("pages.userAuthentication.resetLinkButton"),
              icon: IconProp.Email,
              buttonStyle: ButtonStyleType.NORMAL,
              isLoading: isSendingResetLink,
              onClick: () => {
                setResetLinkError("");
                setResetLinkSuccess("");
                setShowResetLinkModal(true);
              },
            },
          ]}
        >
          <div className="mt-3">
            {ssoManagedWarning ? (
              <Alert
                type={AlertType.WARNING}
                title={ssoManagedWarning}
                className="mb-3"
                dataTestId="reset-link-sso-managed-warning"
              />
            ) : (
              <></>
            )}

            {resetLinkSuccess ? (
              <Alert type={AlertType.SUCCESS} title={resetLinkSuccess} />
            ) : (
              <></>
            )}

            {resetLinkError && !showResetLinkModal ? (
              <Alert type={AlertType.DANGER} title={resetLinkError} />
            ) : (
              <></>
            )}
          </div>
        </Card>

        {/*
         * Clear Sign-In Settings (#9762): last on the page, in the danger
         * style, since it cannot be undone. Their password and its links,
         * passkeys and security keys, authenticator apps, backup codes and
         * two factor authentication go, with the sessions they signed in
         * to without SSO. Not for your own account, whose settings are in
         * your User Profile.
         */}
        <Card
          title={t("pages.userAuthentication.clearSignInCardTitle")}
          description={t("pages.userAuthentication.clearSignInCardDescription")}
          buttons={[
            {
              title: t("pages.userAuthentication.clearSignInButton"),
              icon: IconProp.Trash,
              buttonStyle: ButtonStyleType.DANGER,
              disabled: isOwnAccount,
              tooltip: isOwnAccount
                ? t("pages.userAuthentication.clearSignInOwnAccountTooltip")
                : undefined,
              onClick: () => {
                setClearSignInError("");
                setClearSignInResult(null);
                setIsMasterAdminConfirmed(false);
                setShowClearSignInModal(true);
              },
            },
          ]}
        >
          <div className="mt-3">
            {clearSignInResult ? (
              <Alert
                type={
                  clearSignInResult === "cleared"
                    ? AlertType.SUCCESS
                    : AlertType.INFO
                }
                title={
                  clearSignInResult === "cleared"
                    ? t("pages.userAuthentication.clearSignInSuccess")
                    : t("pages.userAuthentication.clearSignInAlreadyCleared")
                }
              />
            ) : (
              <></>
            )}

            {clearSignInError && !showClearSignInModal ? (
              <Alert type={AlertType.DANGER} title={clearSignInError} />
            ) : (
              <></>
            )}
          </div>
        </Card>

        {showClearSignInModal ? (
          <ConfirmModal
            title={t("pages.userAuthentication.clearSignInModalTitle")}
            isTitleTranslated={true}
            description={
              <div className="space-y-4">
                <p>
                  {t("pages.userAuthentication.clearSignInModalDescription")}
                </p>
                {status?.isMasterAdmin ? (
                  <Checkbox
                    title={t(
                      "pages.userAuthentication.clearSignInMasterAdminConfirmation",
                    )}
                    value={isMasterAdminConfirmed}
                    onChange={(value: boolean) => {
                      setIsMasterAdminConfirmed(value);
                    }}
                    dataTestId="clear-sign-in-master-admin-confirmation"
                  />
                ) : (
                  <></>
                )}
              </div>
            }
            submitButtonText={t(
              "pages.userAuthentication.clearSignInModalSubmit",
            )}
            submitButtonType={ButtonStyleType.DANGER}
            disableSubmitButton={
              status?.isMasterAdmin === true && !isMasterAdminConfirmed
            }
            isLoading={isClearingSignIn}
            error={clearSignInError || undefined}
            onSubmit={() => {
              clearSignIn().catch(() => {
                // Surfaced through clearSignInError.
              });
            }}
            onClose={() => {
              setShowClearSignInModal(false);
              setIsMasterAdminConfirmed(false);
            }}
          />
        ) : (
          <></>
        )}

        {showRequireTwoFactorModal ? (
          <ConfirmModal
            title={t("pages.userAuthentication.twoFactorRequireModalTitle")}
            isTitleTranslated={true}
            description={t(
              "pages.userAuthentication.twoFactorRequireModalDescription",
            )}
            submitButtonText={t(
              "pages.userAuthentication.twoFactorRequireModalSubmit",
            )}
            submitButtonType={ButtonStyleType.PRIMARY}
            isLoading={isSavingTwoFactor}
            error={twoFactorError || undefined}
            onSubmit={() => {
              setTwoFactorAuthRequired(true).catch(() => {
                // Surfaced through twoFactorError.
              });
            }}
            onClose={() => {
              setShowRequireTwoFactorModal(false);
            }}
          />
        ) : (
          <></>
        )}

        {showDoNotRequireTwoFactorModal ? (
          <ConfirmModal
            title={t(
              "pages.userAuthentication.twoFactorDoNotRequireModalTitle",
            )}
            isTitleTranslated={true}
            description={t(
              "pages.userAuthentication.twoFactorDoNotRequireModalDescription",
            )}
            submitButtonText={t(
              "pages.userAuthentication.twoFactorDoNotRequireModalSubmit",
            )}
            submitButtonType={ButtonStyleType.PRIMARY}
            isLoading={isSavingTwoFactor}
            error={twoFactorError || undefined}
            onSubmit={() => {
              setTwoFactorAuthRequired(false).catch(() => {
                // Surfaced through twoFactorError.
              });
            }}
            onClose={() => {
              setShowDoNotRequireTwoFactorModal(false);
            }}
          />
        ) : (
          <></>
        )}

        {showResetTwoFactorModal ? (
          <ConfirmModal
            title={t("pages.userAuthentication.twoFactorResetModalTitle")}
            isTitleTranslated={true}
            description={t(
              "pages.userAuthentication.twoFactorResetModalDescription",
            )}
            submitButtonText={t(
              "pages.userAuthentication.twoFactorResetModalSubmit",
            )}
            submitButtonType={ButtonStyleType.DANGER}
            isLoading={isSavingTwoFactor}
            error={twoFactorError || undefined}
            onSubmit={() => {
              resetTwoFactorAuth().catch(() => {
                // Surfaced through twoFactorError.
              });
            }}
            onClose={() => {
              setShowResetTwoFactorModal(false);
            }}
          />
        ) : (
          <></>
        )}

        {showResetLinkModal ? (
          <ConfirmModal
            title={t("pages.userAuthentication.resetLinkModalTitle")}
            isTitleTranslated={true}
            description={t(
              "pages.userAuthentication.resetLinkModalDescription",
            )}
            submitButtonText={t(
              "pages.userAuthentication.resetLinkModalSubmit",
            )}
            submitButtonType={ButtonStyleType.PRIMARY}
            isLoading={isSendingResetLink}
            error={resetLinkError || undefined}
            onSubmit={() => {
              sendPasswordResetLink().catch(() => {
                // Surfaced through resetLinkError.
              });
            }}
            onClose={() => {
              setShowResetLinkModal(false);
            }}
          />
        ) : (
          <></>
        )}
      </div>
    </ModelPage>
  );
};

export default UserAuthentication;
