import { useState, useEffect } from "react";
import { Platform } from "react-native";
import NetInfo, { NetInfoState } from "@react-native-community/netinfo";

/*
 * An iPhone does not say whether there is internet, so the library would ask
 * Google, once a minute. OneUptime is often run where nothing may leave the
 * network: the library asks nobody, and says that there is no internet. The app
 * then asks its own server, as on any network without (useServerAnswers).
 */
if (Platform.OS === "ios") {
  NetInfo.configure({
    reachabilityShouldRun: (): boolean => {
      return false;
    },
  });
}

interface NetworkStatus {
  isConnected: boolean;
  isInternetReachable: boolean | null;
}

export function useNetworkStatus(): NetworkStatus {
  const [status, setStatus] = useState<NetworkStatus>({
    isConnected: true,
    isInternetReachable: true,
  });

  useEffect((): (() => void) => {
    const unsubscribe: () => void = NetInfo.addEventListener(
      (state: NetInfoState): void => {
        setStatus({
          isConnected: state.isConnected ?? true,
          isInternetReachable: state.isInternetReachable,
        });
      },
    );

    return (): void => {
      unsubscribe();
    };
  }, []);

  return status;
}
