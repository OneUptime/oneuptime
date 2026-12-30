import {
  NetworkProbeFacts,
  NetworkProbeSetup,
  PROBE_WAITING_POLL_INTERVAL_IN_MS,
  getNetworkProbeSetup,
  shouldPollProbeSetup,
} from "./NetworkProbeSetup";
import ProbeUtil from "../../Utils/Probe";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Probe from "Common/Models/DatabaseModels/Probe";
import URL from "Common/Types/API/URL";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import { APP_API_URL, BILLING_ENABLED } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import React, { useCallback, useEffect, useRef, useState } from "react";

/*
 * The project's own probes, as the Network first-run path needs them: which
 * are checking in and which are added but not running yet - asked again
 * every few seconds while one is waiting, so the step turns green on its own
 * once the probe starts.
 *
 * Global probes are read only to say, on a self-hosted server, that the
 * server's own probe can be used too (NetworkProbeSetup explains why).
 */

export interface NetworkProbesState {
  isLoading: boolean;
  /*
   * Null when the project's probes could not be read - a role that is told
   * of none. The step then says what a probe is, and claims nothing about
   * whether there is one.
   */
  setup: NetworkProbeSetup | null;
  // A self-hosted server with a probe of its own.
  hasServerProbe: boolean;
  canAddProbe: boolean;
  refresh: () => Promise<void>;
}

function toFacts(probe: Probe): NetworkProbeFacts {
  return {
    id: probe._id?.toString() || "",
    name: probe.name || "",
    connectionStatus: probe.connectionStatus || null,
    lastAlive: probe.lastAlive || null,
  };
}

/*
 * The project's probes, or null for a user who is told of none: who reads
 * their list knows that the project has none when it is empty, and so does
 * who may add a device, which is to pick the probe that polls it.
 */
async function readProjectProbes(): Promise<Array<Probe> | null> {
  const probes: Array<Probe> = await ProbeUtil.getProjectProbes({
    select: {
      _id: true,
      name: true,
      connectionStatus: true,
      lastAlive: true,
    },
  });

  const isToldOfThem: boolean =
    probes.length > 0 ||
    PermissionGate.check(new Probe(), ModelAction.Read).isAllowed ||
    PermissionGate.check(new NetworkDevice(), ModelAction.Create).isAllowed;

  return isToldOfThem ? probes : null;
}

async function hasGlobalProbe(): Promise<boolean> {
  /*
   * On OneUptime Cloud the global probes are on the internet, which is the
   * whole reason for this step: they are never offered as the way in.
   */
  if (BILLING_ENABLED) {
    return false;
  }

  try {
    const result: ListResult<Probe> = await ModelAPI.getList<Probe>({
      modelType: Probe,
      query: {},
      limit: 1,
      skip: 0,
      select: {
        _id: true,
      },
      sort: {},
      requestOptions: {
        overrideRequestUrl: URL.fromString(APP_API_URL.toString()).addRoute(
          "/probe/global-probes",
        ),
      },
    });

    return result.data.length > 0;
  } catch {
    // A note, never worth an error.
    return false;
  }
}

export default function useNetworkProbes(): NetworkProbesState {
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [setup, setSetup] = useState<NetworkProbeSetup | null>(null);
  const [hasServerProbe, setHasServerProbe] = useState<boolean>(false);
  const isMounted: React.MutableRefObject<boolean> = useRef<boolean>(true);

  const refresh: () => Promise<void> = useCallback(async (): Promise<void> => {
    try {
      const [probes, serverProbe]: [Array<Probe> | null, boolean] =
        await Promise.all([readProjectProbes(), hasGlobalProbe()]);

      if (!isMounted.current) {
        return;
      }

      setSetup(
        probes === null
          ? null
          : getNetworkProbeSetup(probes.map(toFacts), new Date()),
      );
      setHasServerProbe(serverProbe);
    } catch {
      /*
       * The first-run path still reads well without the probe step's state:
       * it says what a probe is and offers to add one.
       */
      if (isMounted.current) {
        setSetup(null);
      }
    }

    if (isMounted.current) {
      setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    isMounted.current = true;

    refresh().catch(() => {
      // refresh reports its own failures as "unknown".
    });

    return () => {
      isMounted.current = false;
    };
  }, [refresh]);

  // Ask again while a probe is added and not running yet.
  const isWaiting: boolean = setup ? shouldPollProbeSetup(setup) : false;

  /*
   * The project's probes are read again every PROBE_WAITING_POLL_INTERVAL_IN_MS
   * while one is added and not running yet, paused while the tab is hidden
   * (#12692): none while it is hidden, one on coming back, and none while
   * the last read is still running.
   */
  useVisibilityAwareInterval(
    (): Promise<void> => {
      return refresh().catch(() => {
        // refresh reports its own failures as "unknown".
      });
    },
    isWaiting ? PROBE_WAITING_POLL_INTERVAL_IN_MS : null,
  );

  return {
    isLoading,
    setup,
    hasServerProbe,
    canAddProbe: PermissionGate.check(new Probe(), ModelAction.Create)
      .isAllowed,
    refresh,
  };
}
