import React, { useEffect, useRef, useState } from "react";
import { View } from "react-native";
import { NativeStackNavigationProp } from "@react-navigation/native-stack";
import { useNavigation } from "@react-navigation/native";
import { AuthStackParamList } from "../../navigation/types";
import { spacing } from "../../theme";
import { useAuth } from "../../hooks/useAuth";
import { getTokens, type StoredTokens } from "../../storage/keychain";
import {
  getServerUrl,
  isSameServerUrl,
  setServerUrl,
} from "../../storage/serverUrl";
import { validateServerUrl } from "../../api/auth";
import { parseServerPairingUrl } from "../../auth/serverPairing";
import AuthLayout, {
  AuthLink,
  AuthTextField,
  authPrimaryButtonStyle,
} from "../../components/AuthLayout";
import Banner from "../../components/Banner";
import GradientButton from "../../components/GradientButton";

type ServerUrlNavigationProp = NativeStackNavigationProp<
  AuthStackParamList,
  "ServerUrl"
>;

const URL_SCHEME_PATTERN: RegExp = /^[a-z][a-z0-9+.-]*:\/\//i;

interface ServerUrlScreenProps {
  route?: {
    params?: AuthStackParamList["ServerUrl"];
  };
}

export default function ServerUrlScreen(
  props?: ServerUrlScreenProps,
): React.JSX.Element {
  const { setNeedsServerUrl, cancelTwoFactor, logout } = useAuth();
  const navigation: ServerUrlNavigationProp =
    useNavigation<ServerUrlNavigationProp>();
  const prefillServerUrl: string | undefined =
    props?.route?.params?.prefillServerUrl;
  const [url, setUrl] = useState(prefillServerUrl || "https://oneuptime.com");
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const hasEditedUrl: React.MutableRefObject<boolean> = useRef(
    Boolean(prefillServerUrl),
  );

  useEffect(() => {
    if (prefillServerUrl) {
      hasEditedUrl.current = true;
      setUrl(prefillServerUrl);
      setError(null);
      return undefined;
    }

    let mounted: boolean = true;
    void getServerUrl()
      .then((storedUrl: string): void => {
        if (mounted && !hasEditedUrl.current) {
          setUrl(storedUrl);
        }
      })
      .catch((): void => {
        // Keep the editable default available when local storage is unreadable.
      });
    return (): void => {
      mounted = false;
    };
  }, [prefillServerUrl]);

  const handleConnect: () => Promise<void> = async (): Promise<void> => {
    if (isLoading) {
      return;
    }
    if (!url.trim()) {
      setError("Please enter a server URL");
      return;
    }

    setError(null);
    setIsLoading(true);

    try {
      const pairing: { serverUrl: string } | null = parseServerPairingUrl(url);
      const trimmed: string = url.trim().replace(/\/+$/, "");
      const hasScheme: boolean = URL_SCHEME_PATTERN.test(trimmed);
      const normalizedUrl: string = pairing
        ? pairing.serverUrl
        : hasScheme
          ? trimmed
          : `https://${trimmed}`;
      if (pairing || !hasScheme) {
        setUrl(normalizedUrl);
      }
      const isValid: boolean = await validateServerUrl(normalizedUrl);

      if (!isValid) {
        setError(
          "Could not connect to the server. Please check the URL and try again.",
        );
        return;
      }

      /*
       * A sign-in left behind this screen ends with the server it was made
       * on: its session, stored before its backup codes are shown, and a
       * second step still waiting, which holds its password.
       */
      const session: StoredTokens | null = await getTokens().catch((): null => {
        return null;
      });

      if (session && !isSameServerUrl(session.serverUrl, normalizedUrl)) {
        await logout();
      }

      cancelTwoFactor();
      await setServerUrl(normalizedUrl);
      setNeedsServerUrl(false);
      /*
       * AuthStackNavigator starts on Login, so Change Server pushes ServerUrl
       * on top of it ([Login, ServerUrl]). Calling navigate("Login") in React
       * Navigation v7 pushes a second Login screen instead of returning to the
       * existing one. popTo("Login") pops back to Login when it is already on
       * the stack and replaces ServerUrl with Login when ServerUrl was the
       * initial route.
       */
      if (typeof navigation.popTo === "function") {
        navigation.popTo("Login");
      } else {
        navigation.navigate("Login");
      }
    } catch {
      setError("An unexpected error occurred. Please try again.");
    } finally {
      setIsLoading(false);
    }
  };

  const canReturnToSignIn: boolean =
    typeof navigation.canGoBack === "function" && navigation.canGoBack();

  const handleBackToSignIn: () => void = (): void => {
    if (isLoading) {
      return;
    }
    setNeedsServerUrl(false);
    navigation.goBack();
  };

  return (
    <AuthLayout
      showBrand
      compact
      title="Connect your workspace"
      description="Enter your team's OneUptime address to get started."
    >
      <View style={{ gap: spacing.xl }}>
        <AuthTextField
          label="Server URL"
          containerTestID="server-url-field"
          icon="globe-outline"
          accessibilityLabel="Server URL"
          accessibilityHint="Enter the full address of your OneUptime server, including https://, or paste a oneuptime://connect pairing link."
          editable={!isLoading}
          errorMessage={error}
          value={url}
          onChangeText={(text: string) => {
            hasEditedUrl.current = true;
            const pairing: { serverUrl: string } | null =
              parseServerPairingUrl(text);
            setUrl(pairing ? pairing.serverUrl : text);
            setError(null);
          }}
          placeholder="https://oneuptime.com"
          autoCapitalize="none"
          autoCorrect={false}
          keyboardType="url"
          textContentType="URL"
          returnKeyType="go"
          onSubmitEditing={handleConnect}
        />

        <GradientButton
          label="Connect"
          onPress={handleConnect}
          loading={isLoading}
          disabled={isLoading}
          style={authPrimaryButtonStyle}
        />

        {canReturnToSignIn ? (
          <AuthLink
            testID="server-url-back"
            label="Back to sign in"
            icon="arrow-back"
            disabled={isLoading}
            onPress={handleBackToSignIn}
          />
        ) : null}
      </View>

      <Banner
        tone="neutral"
        icon="information-circle-outline"
        message="Using OneUptime Cloud? Keep the address above. Self-hosting? Enter your own server URL or paste a pairing link."
        style={{ marginTop: spacing.xxl }}
      />
    </AuthLayout>
  );
}
