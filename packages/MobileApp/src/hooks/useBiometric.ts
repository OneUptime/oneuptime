import { useState, useEffect, useCallback } from "react";
import * as LocalAuthentication from "expo-local-authentication";
import {
  getBiometricEnabled,
  setBiometricEnabled as storeBiometricEnabled,
  subscribeBiometricEnabled,
} from "../storage/preferences";

interface BiometricState {
  isAvailable: boolean;
  isEnabled: boolean;
  isLoaded: boolean;
  biometricType: string;
  authenticate: () => Promise<boolean>;
  setEnabled: (enabled: boolean) => Promise<void>;
}

export function useBiometric(): BiometricState {
  const [isAvailable, setIsAvailable] = useState<boolean>(false);
  const [isEnabled, setIsEnabled] = useState<boolean>(false);
  const [isLoaded, setIsLoaded] = useState<boolean>(false);
  const [biometricType, setBiometricType] = useState<string>("Biometrics");

  useEffect((): (() => void) => {
    let active: boolean = true;

    const check: () => Promise<void> = async (): Promise<void> => {
      try {
        const compatible: boolean =
          await LocalAuthentication.hasHardwareAsync();
        const enrolled: boolean = await LocalAuthentication.isEnrolledAsync();
        if (!active) {
          return;
        }
        setIsAvailable(compatible && enrolled);

        if (compatible) {
          const types: LocalAuthentication.AuthenticationType[] =
            await LocalAuthentication.supportedAuthenticationTypesAsync();
          if (!active) {
            return;
          }
          if (
            types.includes(
              LocalAuthentication.AuthenticationType.FACIAL_RECOGNITION,
            )
          ) {
            setBiometricType("Face ID");
          } else if (
            types.includes(LocalAuthentication.AuthenticationType.FINGERPRINT)
          ) {
            setBiometricType("Fingerprint");
          }
        }

        const enabled: boolean = await getBiometricEnabled();
        if (!active) {
          return;
        }
        setIsEnabled(enabled);
      } catch {
        // Unsupported platform or storage failure: degrade safely without crashing.
      } finally {
        if (active) {
          setIsLoaded(true);
        }
      }
    };

    void check();

    const unsubscribe: () => void = subscribeBiometricEnabled(
      (enabled: boolean): void => {
        if (active) {
          setIsEnabled(enabled);
        }
      },
    );

    return (): void => {
      active = false;
      unsubscribe();
    };
  }, []);

  const authenticate: () => Promise<boolean> =
    useCallback(async (): Promise<boolean> => {
      try {
        const result: LocalAuthentication.LocalAuthenticationResult =
          await LocalAuthentication.authenticateAsync({
            promptMessage: "Authenticate to access OneUptime",
            fallbackLabel: "Use passcode",
            disableDeviceFallback: false,
          });
        return result.success;
      } catch {
        return false;
      }
    }, []);

  const setEnabled: (enabled: boolean) => Promise<void> = useCallback(
    async (enabled: boolean): Promise<void> => {
      try {
        if (enabled) {
          const result: LocalAuthentication.LocalAuthenticationResult =
            await LocalAuthentication.authenticateAsync({
              promptMessage: "Confirm to enable biometric unlock",
              fallbackLabel: "Use passcode",
              disableDeviceFallback: false,
            });
          if (!result.success) {
            return;
          }
        }
        await storeBiometricEnabled(enabled);
        setIsEnabled(enabled);
      } catch {
        // Leave the stored preference unchanged when native auth or storage throws.
      }
    },
    [],
  );

  return {
    isAvailable,
    isEnabled,
    isLoaded,
    biometricType,
    authenticate,
    setEnabled,
  };
}
