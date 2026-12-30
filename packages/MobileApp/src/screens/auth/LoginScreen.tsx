import React, { useState, useEffect, useRef } from "react";
import { View, TextInput } from "react-native";
import { spacing } from "../../theme";
import { useAuth } from "../../hooks/useAuth";
import {
  usePasskeyAuthSession,
  type PasskeyRunContext,
} from "../../hooks/usePasskeyAuthSession";
import { LoginResponse } from "../../api/auth";
import {
  fetchServerSignInMethods,
  type ServerSignInMethods,
} from "../../api/sso";
import {
  DEFAULT_SERVER_URL,
  getServerUrl,
  isDefaultCloudServerUrl,
  subscribeServerUrlChange,
} from "../../storage/serverUrl";
import {
  buildOAuthSignInUrl,
  type OAuthSignInProvider,
} from "../../sso/providerUrl";
import {
  openSsoAuthSession,
  type SsoAuthSessionOutcome,
} from "../../sso/authSession";
import {
  completeSsoLoginFromUrl,
  type CompleteSsoLoginOutcome,
} from "../../sso/session";
import { NativeStackNavigationProp } from "@react-navigation/native-stack";
import { useNavigation } from "@react-navigation/native";
import { AuthStackParamList } from "../../navigation/types";
import AuthLayout, {
  AuthDivider,
  AuthLink,
  AuthNotice,
  AuthTextField,
  authPrimaryButtonStyle,
} from "../../components/AuthLayout";
import AppText from "../../components/AppText";
import Card from "../../components/Card";
import GradientButton from "../../components/GradientButton";
import IconBadge from "../../components/IconBadge";
import { getFriendlyErrorMessage } from "../../utils/error";
import { PasskeyProgress } from "../../passkeys/signIn";
import { getSessionEndedNotice } from "../../auth/sessionEnded";

// Why the server signed the person out, above the form (issue #8381).
export const SESSION_ENDED_NOTICE_TEST_ID: string = "session-ended-notice";

type LoginNavigationProp = NativeStackNavigationProp<
  AuthStackParamList,
  "Login"
>;

function isCloudAddress(url: string): boolean {
  if (typeof isDefaultCloudServerUrl === "function") {
    return isDefaultCloudServerUrl(url);
  }
  const normalized: string = url.replace(/\/+$/, "").toLowerCase();
  return normalized === (DEFAULT_SERVER_URL || "https://oneuptime.com");
}

export default function LoginScreen(): React.JSX.Element {
  const {
    login,
    loginWithPasskey,
    setNeedsServerUrl,
    setIsAuthenticated,
    sessionEndReason,
    unsentChanges,
  } = useAuth();
  const navigation: LoginNavigationProp = useNavigation<LoginNavigationProp>();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const passwordInput: React.RefObject<TextInput | null> =
    useRef<TextInput>(null);
  const [serverUrl, setServerUrlState] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [oauthProviderLoading, setOauthProviderLoading] =
    useState<OAuthSignInProvider | null>(null);
  const [oauthError, setOauthError] = useState<string | null>(null);
  const [signInMethods, setSignInMethods] = useState<ServerSignInMethods>({
    isGoogleSignInEnabled: false,
    isMicrosoftSignInEnabled: false,
    isSsoRequired: false,
  });
  const [error, setError] = useState<string | null>(null);
  const [showPasskeyHelp, setShowPasskeyHelp] = useState(false);
  const passkey: ReturnType<typeof usePasskeyAuthSession<PasskeyProgress>> =
    usePasskeyAuthSession<PasskeyProgress>({
      canceledNotice:
        "Passkey sign-in canceled. You can try again or use another sign-in option.",
    });
  const passkeyProgress: PasskeyProgress | null = passkey.progress;
  const passkeyNotice: string | null = passkey.notice;
  const passkeyError: string | null = passkey.error;
  const isPasskeyLoading: boolean = passkey.isBusy;
  const isOAuthLoading: boolean = oauthProviderLoading !== null;

  useEffect(() => {
    let mounted: boolean = true;
    const refreshServerUrl: () => void = (): void => {
      void getServerUrl()
        .then((url: string): void => {
          if (mounted) {
            setServerUrlState(url);
          }
        })
        .catch((): void => {
          // A failed storage read should leave sign-in available for retry.
        });
    };
    refreshServerUrl();
    const removeServerListener: (() => void) | undefined =
      typeof subscribeServerUrlChange === "function"
        ? subscribeServerUrlChange((nextUrl: string): void => {
            if (mounted) {
              setServerUrlState(nextUrl);
            }
          })
        : undefined;
    const removeFocus: (() => void) | undefined = navigation.addListener?.(
      "focus",
      refreshServerUrl,
    );
    const removeBlur: (() => void) | undefined = navigation.addListener?.(
      "blur",
      (): void => {
        passkey.abortSilently();
      },
    );
    return (): void => {
      mounted = false;
      removeServerListener?.();
      removeFocus?.();
      removeBlur?.();
    };
  }, [passkey.abortSilently]);

  /*
   * Discover whether the active server offers Continue with Google or Sign in
   * with Microsoft. When unavailable or while loading, neither button appears.
   */
  useEffect(() => {
    if (!serverUrl || typeof fetchServerSignInMethods !== "function") {
      return undefined;
    }
    let mounted: boolean = true;
    void fetchServerSignInMethods(serverUrl)
      .then((methods: ServerSignInMethods): void => {
        if (mounted) {
          setSignInMethods(methods);
        }
      })
      .catch((): void => {
        if (mounted) {
          setSignInMethods({
            isGoogleSignInEnabled: false,
            isMicrosoftSignInEnabled: false,
            isSsoRequired: false,
          });
        }
      });
    return (): void => {
      mounted = false;
    };
  }, [serverUrl]);

  const handleOAuthSignIn: (
    provider: OAuthSignInProvider,
  ) => Promise<void> = async (provider: OAuthSignInProvider): Promise<void> => {
    if (isLoading || isPasskeyLoading || isOAuthLoading) {
      return;
    }

    setError(null);
    setOauthError(null);
    setOauthProviderLoading(provider);

    try {
      const activeServerUrl: string = serverUrl || (await getServerUrl());
      const authUrl: string = buildOAuthSignInUrl(activeServerUrl, provider);
      const outcome: SsoAuthSessionOutcome = await openSsoAuthSession(authUrl);

      if (outcome.status === "cancelled") {
        return;
      }

      if (outcome.status === "error") {
        setOauthError(outcome.message);
        return;
      }

      const completed: CompleteSsoLoginOutcome = await completeSsoLoginFromUrl(
        outcome.url,
      );

      if (completed.status === "error") {
        setOauthError(completed.message);
        return;
      }

      setIsAuthenticated(true);
    } catch (err: unknown) {
      setOauthError(getFriendlyErrorMessage(err));
    } finally {
      setOauthProviderLoading(null);
    }
  };

  const handlePasskeyLogin: () => Promise<void> = async (): Promise<void> => {
    await passkey.start(
      async ({
        signal,
        onProgress,
        isActive,
      }: PasskeyRunContext<PasskeyProgress>): Promise<void> => {
        const response: LoginResponse | null = await loginWithPasskey({
          signal,
          onProgress,
        });
        if (isActive() && !response) {
          passkey.setNotice(
            "Passkey sign-in canceled. You can try again or use another sign-in option.",
          );
        }
      },
      {
        blocked: isLoading || isOAuthLoading,
        onBeforeStart: (): void => {
          setError(null);
        },
      },
    );
  };

  const handleCancelPasskey: () => void = (): void => {
    passkey.cancel();
  };

  const handleLogin: () => Promise<void> = async (): Promise<void> => {
    if (isPasskeyLoading || isLoading || isOAuthLoading) {
      return;
    }
    if (!email.trim() || !password.trim()) {
      setError("Email and password are required.");
      return;
    }

    setError(null);
    setIsLoading(true);

    try {
      const response: LoginResponse = await login(email.trim(), password);

      /*
       * Both of these used to be a dead end with an apology in it: "not yet
       * supported in the mobile app, please use the web dashboard". For an
       * on-call engineer that is the wrong answer at the worst possible time,
       * because the dashboard they are being sent to is the one with the
       * incident on it. Now they are screens.
       *
       * Enrolment is checked FIRST and the order is load-bearing: an account
       * being forced to enrol has no factors set up, so `totpAuthList` is
       * empty for it and the challenge screen would have nothing to offer.
       *
       * The credentials are already on the auth context by this point -- the
       * verify routes re-submit them, because no session exists until one of
       * them succeeds -- so neither navigation carries anything sensitive.
       */
      if (response.twoFactorEnrolmentRequired) {
        navigation.navigate("TwoFactorEnrolment");
        return;
      }

      if (response.twoFactorRequired) {
        navigation.navigate("TwoFactor");
      }
    } catch (err: unknown) {
      setError(getFriendlyErrorMessage(err));
    } finally {
      setIsLoading(false);
    }
  };

  const handleSSOLogin: () => void = (): void => {
    if (isPasskeyLoading || isLoading || isOAuthLoading) {
      return;
    }
    navigation.navigate("SSOLogin");
  };

  const handleChangeServer: () => void = (): void => {
    if (passkeyProgress === "verifying" || isLoading || isOAuthLoading) {
      return;
    }
    if (isPasskeyLoading) {
      handleCancelPasskey();
    }
    setNeedsServerUrl(true);
    navigation.navigate("ServerUrl");
  };

  const sessionEndedNotice: string | null = getSessionEndedNotice(
    sessionEndReason,
    unsentChanges,
  );
  const isBusy: boolean = isLoading || isPasskeyLoading || isOAuthLoading;
  const isCloudServer: boolean =
    Boolean(serverUrl) && isCloudAddress(serverUrl);
  const showGoogleButton: boolean =
    signInMethods.isGoogleSignInEnabled && !signInMethods.isSsoRequired;
  const showMicrosoftButton: boolean =
    signInMethods.isMicrosoftSignInEnabled && !signInMethods.isSsoRequired;

  return (
    <AuthLayout
      showBrand
      compact
      title="Welcome back"
      description="Sign in to your workspace."
    >
      <Card padding={spacing.lg + 2} style={{ gap: spacing.lg }}>
        {/*
         * Why the server signed the person out, when it said why: its idle
         * timeout or its session length. Without it the app seems to sign
         * itself out, and nothing tells a server's rule from a bug. And that
         * something they did offline was lost with it. Gone once they sign in
         * again (AuthProvider).
         */}
        {sessionEndedNotice ? (
          <AuthNotice
            tone="info"
            icon="time-outline"
            live
            testID={SESSION_ENDED_NOTICE_TEST_ID}
            message={sessionEndedNotice}
          />
        ) : null}

        <AuthTextField
          label="Email"
          containerTestID="login-email-field"
          icon="mail-outline"
          accessibilityLabel="Email"
          value={email}
          editable={!isBusy}
          invalid={Boolean(error) && !email.trim()}
          onChangeText={(text: string) => {
            setEmail(text);
            setError(null);
          }}
          placeholder="you@example.com"
          autoCapitalize="none"
          autoCorrect={false}
          autoComplete="email"
          keyboardType="email-address"
          textContentType="emailAddress"
          returnKeyType="next"
          onSubmitEditing={() => {
            passwordInput.current?.focus();
          }}
          submitBehavior="submit"
        />

        <AuthTextField
          inputRef={passwordInput}
          label="Password"
          containerTestID="login-password-field"
          icon="lock-closed-outline"
          accessibilityLabel="Password"
          revealable
          value={password}
          editable={!isBusy}
          invalid={Boolean(error) && !password.trim()}
          onChangeText={(text: string) => {
            setPassword(text);
            setError(null);
          }}
          placeholder="Your password"
          autoCapitalize="none"
          autoCorrect={false}
          spellCheck={false}
          autoComplete="current-password"
          secureTextEntry
          textContentType="password"
          returnKeyType="go"
          onSubmitEditing={handleLogin}
        />

        {error ? <AuthNotice tone="danger" message={error} /> : null}

        <GradientButton
          label="Sign In"
          onPress={handleLogin}
          loading={isLoading}
          disabled={isBusy}
          style={authPrimaryButtonStyle}
        />

        {/*
         * Under the password button, where the web sign-in puts it and where
         * somebody who has just failed to remember their password is
         * already looking.
         */}
        <View style={{ marginTop: -spacing.sm }}>
          <AuthLink
            label="Forgot password?"
            testID="forgot-password-link"
            disabled={isBusy}
            onPress={() => {
              navigation.navigate("ForgotPassword");
            }}
          />
        </View>
      </Card>

      {/*
       * The other ways in, under "or", in the order and words of the web
       * sign-in page: single sign-on, then a passkey, last, so that what a
       * passkey attempt says - its progress, a cancel, an error, and "New to
       * passkeys?" - sits right under the button that started it.
       */}
      <AuthDivider label="or" />

      <View testID="alternative-sign-in" style={{ gap: spacing.md }}>
        <GradientButton
          testID="sso-sign-in"
          label="Sign in with SSO"
          onPress={handleSSOLogin}
          variant="secondary"
          icon="shield-checkmark-outline"
          disabled={isBusy}
        />

        {showGoogleButton ? (
          <GradientButton
            testID="google-sign-in"
            label="Continue with Google"
            onPress={(): void => {
              void handleOAuthSignIn("google");
            }}
            variant="secondary"
            icon="logo-google"
            loading={oauthProviderLoading === "google"}
            disabled={isBusy}
          />
        ) : null}

        {showMicrosoftButton ? (
          <GradientButton
            testID="microsoft-sign-in"
            label="Sign in with Microsoft"
            onPress={(): void => {
              void handleOAuthSignIn("microsoft");
            }}
            variant="secondary"
            icon="logo-microsoft"
            loading={oauthProviderLoading === "microsoft"}
            disabled={isBusy}
          />
        ) : null}

        {oauthError ? <AuthNotice tone="danger" message={oauthError} /> : null}

        <GradientButton
          testID="passkey-sign-in"
          label={
            passkeyProgress === "preparing"
              ? "Preparing passkey sign-in…"
              : passkeyProgress === "browser"
                ? "Continue in your browser…"
                : passkeyProgress === "verifying"
                  ? "Completing sign-in…"
                  : passkeyError || passkeyNotice
                    ? "Try passkey again"
                    : "Sign in with a passkey"
          }
          onPress={(): void => {
            void handlePasskeyLogin();
          }}
          loading={isPasskeyLoading}
          disabled={isBusy}
          icon="finger-print-outline"
          variant="secondary"
        />
        {isPasskeyLoading ? (
          <AuthNotice
            tone="info"
            live
            icon={
              passkeyProgress === "verifying"
                ? "checkmark-circle"
                : "finger-print-outline"
            }
            message={
              passkeyProgress === "preparing"
                ? "Preparing a secure sign-in…"
                : passkeyProgress === "browser"
                  ? "Choose your passkey in the browser, then return to OneUptime."
                  : "Passkey confirmed. Completing your sign-in…"
            }
          />
        ) : null}
        {isPasskeyLoading && passkeyProgress !== "verifying" ? (
          <AuthLink
            label="Cancel"
            accessibilityLabel="Cancel passkey sign-in"
            onPress={handleCancelPasskey}
          />
        ) : null}
        {passkeyError ? (
          <AuthNotice tone="danger" message={passkeyError} />
        ) : null}
        {passkeyNotice ? (
          <AuthNotice tone="neutral" live message={passkeyNotice} />
        ) : null}
      </View>

      <View style={{ marginTop: spacing.xs }}>
        <AuthLink
          label="New to passkeys?"
          trailingIcon={showPasskeyHelp ? "chevron-up" : "chevron-down"}
          accessibilityState={{ expanded: showPasskeyHelp }}
          aria-expanded={showPasskeyHelp}
          onPress={(): void => {
            setShowPasskeyHelp(!showPasskeyHelp);
          }}
        />
      </View>
      {showPasskeyHelp ? (
        <Card variant="tinted" padding={spacing.lg}>
          {/*
           * The menu as the web dashboard draws it. "Passkeys & Two Factor
           * Auth" was retired there; the web sign-in page's help names the
           * same path.
           */}
          <AppText variant="subhead" tone="secondary">
            Sign in on the OneUptime website with your password or SSO, then
            open User Profile → Security → Passkeys to add a passkey. Use that
            passkey here on the same server.
          </AppText>
        </Card>
      ) : null}

      {isCloudServer ? (
        <View
          testID="cloud-server-footer"
          style={{ marginTop: spacing.xxl, alignItems: "center" }}
        >
          <AuthLink
            testID="self-hosted-change-server"
            label="Using self-hosted? Change server"
            icon="swap-horizontal-outline"
            onPress={handleChangeServer}
            disabled={
              isLoading || isOAuthLoading || passkeyProgress === "verifying"
            }
          />
        </View>
      ) : (
        <Card
          variant="outlined"
          testID="connected-server"
          style={{ marginTop: spacing.xxl }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.md,
            }}
          >
            <IconBadge name="server-outline" size="sm" />
            <View style={{ flex: 1, minWidth: 0, gap: spacing.xxs }}>
              <AppText variant="overline" tone="secondary">
                Connected server
              </AppText>
              {serverUrl ? (
                <AppText selectable variant="subhead" numberOfLines={2}>
                  {serverUrl}
                </AppText>
              ) : null}
            </View>
          </View>
          <View
            style={{
              marginTop: spacing.sm,
              marginLeft: 30 + spacing.md,
            }}
          >
            <AuthLink
              label="Change Server"
              align="start"
              icon="swap-horizontal-outline"
              onPress={handleChangeServer}
              disabled={
                isLoading || isOAuthLoading || passkeyProgress === "verifying"
              }
            />
          </View>
        </Card>
      )}
    </AuthLayout>
  );
}
