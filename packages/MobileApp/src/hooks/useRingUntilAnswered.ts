import { useCallback, useEffect, useState } from "react";
import {
  readRingsUntilAnswered,
  saveRingsUntilAnswered,
} from "../notifications/pageAlarm";
import logger from "../utils/logger";

export interface RingUntilAnswered {
  /*
   * Whether a critical page rings on this phone until somebody answers it.
   * Null until the phone has said, and where there is no such choice: an
   * iPhone, which plays a page's sound once, and Android 7.
   */
  isOn: boolean | null;
  setIsOn: (isOn: boolean) => Promise<void>;
}

/** The person's choice to have critical pages ring until they are answered. */
export function useRingUntilAnswered(): RingUntilAnswered {
  const [isOn, setShown] = useState<boolean | null>(null);

  useEffect((): (() => void) => {
    let isActive: boolean = true;

    readRingsUntilAnswered()
      .then((stored: boolean | null): void => {
        if (isActive) {
          setShown(stored);
        }
      })
      .catch((error: unknown): void => {
        logger.warn(
          "[CriticalAlerts] Could not read whether pages ring until answered:",
          error,
        );
      });

    return (): void => {
      isActive = false;
    };
  }, []);

  const setIsOn: (next: boolean) => Promise<void> = useCallback(
    async (next: boolean): Promise<void> => {
      setShown(next);

      try {
        await saveRingsUntilAnswered(next);
      } catch (error: unknown) {
        logger.error(
          "[CriticalAlerts] Could not keep whether pages ring until answered:",
          error,
        );
        // The switch shows what is in force, not what was asked for.
        setShown(!next);
      }
    },
    [],
  );

  return { isOn, setIsOn };
}
