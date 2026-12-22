import { RealtimeRoute } from "Common/ServiceRoute";
import URL from "Common/Types/API/URL";
import { InstallationHealthFinding } from "Common/Types/InstallationHealth/InstallationHealth";
import LiveUpdatesCheckUtil, {
  LiveUpdatesCheckResult,
} from "Common/Types/InstallationHealth/LiveUpdatesCheck";
import { HOST, HTTP_PROTOCOL } from "Common/UI/Config";
import { getPageServerInstallKind } from "Common/UI/Utils/ServerInstallKind";
import {
  LiveUpdatesCheck,
  runLiveUpdatesCheck,
} from "Common/UI/Utils/LiveUpdatesCheck";
import { useEffect, useState } from "react";

/*
 * LIVE UPDATES, TESTED FROM THIS BROWSER, FOR WHAT NEEDS ATTENTION (#12776).
 *
 * Starts the test (Common/UI/Utils/LiveUpdatesCheck) a moment after the
 * card opens - its own requests first - and again at each Re-check, to
 * where every page opens its live updates: HTTP_PROTOCOL://HOST, at
 * RealtimeRoute. What went wrong is a finding as soon as it is known; a
 * connection that opens and stays open is none, so behind a proxy that
 * passes live updates on, nothing is said. Leaving the page, or Re-check,
 * closes the test's connection. Each finding links the guide to this
 * install's proxy (#12794).
 */

// How long after the card opens the test starts.
export const LIVE_UPDATES_CHECK_START_DELAY_MS: number = 2000;

export const useLiveUpdatesCheck: (
  attempt: number,
  isOn: boolean,
) => Array<InstallationHealthFinding> = (
  attempt: number,
  isOn: boolean,
): Array<InstallationHealthFinding> => {
  const [findings, setFindings] = useState<Array<InstallationHealthFinding>>(
    [],
  );

  useEffect(() => {
    // What the last test found goes, until this one says.
    setFindings(
      (
        current: Array<InstallationHealthFinding>,
      ): Array<InstallationHealthFinding> => {
        return current.length === 0 ? current : [];
      },
    );

    if (!isOn) {
      return;
    }

    let isCurrent: boolean = true;
    let check: LiveUpdatesCheck | null = null;

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      /*
       * A test that breaks says nothing, as a check the server could not
       * read does: it never blames a proxy for its own fault.
       */
      try {
        check = runLiveUpdatesCheck({
          url: new URL(HTTP_PROTOCOL, HOST).toString(),
          path: RealtimeRoute.toString(),
        });
      } catch {
        return;
      }

      check.result
        .then((found: LiveUpdatesCheckResult | null): void => {
          if (isCurrent && found) {
            setFindings(
              LiveUpdatesCheckUtil.getFindings(
                found,
                getPageServerInstallKind(),
              ),
            );
          }
        })
        .catch((): void => {
          // As above: nothing to say.
        });
    }, LIVE_UPDATES_CHECK_START_DELAY_MS);

    return (): void => {
      isCurrent = false;
      clearTimeout(timer);
      check?.cancel();
    };
  }, [attempt, isOn]);

  return findings;
};
