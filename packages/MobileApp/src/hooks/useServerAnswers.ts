import { useEffect, useState } from "react";
import axios, { type AxiosResponse } from "axios";
import { getServerUrl, subscribeServerUrlChange } from "../storage/serverUrl";

/*
 * WHETHER THE ONEUPTIME SERVER ANSWERS, for a network without the internet.
 * An air-gapped site has its server on that very network, and the app works
 * there as anywhere. A hotel's Wi-Fi nobody has signed in to does not. The
 * phone says the same of both, so the server itself is asked.
 */

export const ASK_SERVER_EVERY_MS: number = 15 * 1000;

async function isServerAnswering(): Promise<boolean> {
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

/** Null while nobody asks, and until the first answer. */
export function useServerAnswers(isAsked: boolean): boolean | null {
  const [answers, setAnswers] = useState<boolean | null>(null);

  useEffect((): (() => void) | undefined => {
    if (!isAsked) {
      return undefined;
    }

    // Only the newest question counts: an earlier one may be of another server.
    let newest: number = 0;
    const ask: () => void = (): void => {
      const question: number = ++newest;
      void isServerAnswering().then((isAnswering: boolean): void => {
        if (question === newest) {
          setAnswers(isAnswering);
        }
      });
    };

    ask();
    const timer: ReturnType<typeof setInterval> = setInterval(
      ask,
      ASK_SERVER_EVERY_MS,
    );
    const stopFollowingAddress: () => void = subscribeServerUrlChange(ask);

    return (): void => {
      newest++;
      clearInterval(timer);
      stopFollowingAddress();
      setAnswers(null);
    };
  }, [isAsked]);

  return answers;
}
