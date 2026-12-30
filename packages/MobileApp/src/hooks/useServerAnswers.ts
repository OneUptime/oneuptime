import { useEffect, useState } from "react";
import axios, { type AxiosResponse } from "axios";
import { getServerUrl, subscribeServerUrlChange } from "../storage/serverUrl";

/*
 * WHETHER THE ONEUPTIME SERVER ANSWERS, for a network without the internet.
 * An air-gapped site has its server on that very network, and the app works
 * there as anywhere. A hotel's Wi-Fi nobody has signed in to does not. The
 * phone says the same of both, so the server itself is asked. An iPhone says
 * it of every network (hooks/useNetworkStatus), so there it always is.
 */

/** How soon it is asked again: while it does not answer, and while it does. */
export const ASK_SILENT_SERVER_EVERY_MS: number = 15 * 1000;
export const ASK_SERVER_EVERY_MS: number = 60 * 1000;

async function askServer(): Promise<boolean> {
  try {
    const response: AxiosResponse = await axios.get(
      `${await getServerUrl()}/api/status`,
      { timeout: 10000 },
    );
    // The server's own words, not the page a Wi-Fi shows in place of any other.
    return response.data?.status === "ok";
  } catch {
    return false;
  }
}

// A question can get lost, as on the old connection of a phone that slept, so one more counts.
async function isServerAnswering(): Promise<boolean> {
  return (await askServer()) || (await askServer());
}

/** Null while nobody asks, and until the first answer. */
export function useServerAnswers(isAsked: boolean): boolean | null {
  const [answers, setAnswers] = useState<boolean | null>(null);

  useEffect((): (() => void) | undefined => {
    if (!isAsked) {
      return undefined;
    }

    // Only the newest question counts: an earlier one may be of another server.
    let newest: number = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask: () => void = (): void => {
      const question: number = ++newest;
      clearTimeout(timer);
      void isServerAnswering().then((isAnswering: boolean): void => {
        if (question === newest) {
          setAnswers(isAnswering);
          timer = setTimeout(
            ask,
            isAnswering ? ASK_SERVER_EVERY_MS : ASK_SILENT_SERVER_EVERY_MS,
          );
        }
      });
    };

    ask();
    const stopFollowingAddress: () => void = subscribeServerUrlChange(ask);

    return (): void => {
      newest++;
      clearTimeout(timer);
      stopFollowingAddress();
      setAnswers(null);
    };
  }, [isAsked]);

  return answers;
}
