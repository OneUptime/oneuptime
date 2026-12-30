import { NativeModules, Platform } from "react-native";
import { renderHook, waitFor } from "@testing-library/react-native";
import { expect, jest, test } from "@jest/globals";
import type * as NetworkStatusModule from "./useNetworkStatus";

/*
 * The network library itself, on a phone that is made up. Android says whether
 * there is internet. An iPhone does not, and there the library asks Google for
 * as long as the app is open, unless it is told not to: OneUptime is often run
 * where nothing may leave the network.
 */

const isSaidByThePhone: boolean = Platform.OS === "android";

test("nobody outside is asked whether there is internet", async () => {
  const askAnybody: jest.SpiedFunction<typeof fetch> = jest
    .spyOn(globalThis, "fetch")
    .mockResolvedValue({ status: 204 } as Response);
  NativeModules["RNCNetInfo"].getCurrentState = async (): Promise<unknown> => {
    return {
      type: "wifi",
      isConnected: true,
      ...(isSaidByThePhone ? { isInternetReachable: true } : {}),
      details: { isConnectionExpensive: false },
    };
  };
  const { useNetworkStatus } =
    jest.requireActual<typeof NetworkStatusModule>("./useNetworkStatus");

  const { result } = await renderHook(() => {
    return useNetworkStatus();
  });

  // Not said counts as "no internet", and then the app asks its own server (useServerAnswers).
  await waitFor(() => {
    expect(result.current).toEqual({
      isConnected: true,
      isInternetReachable: isSaidByThePhone,
    });
  });
  expect(askAnybody).not.toHaveBeenCalled();
});
