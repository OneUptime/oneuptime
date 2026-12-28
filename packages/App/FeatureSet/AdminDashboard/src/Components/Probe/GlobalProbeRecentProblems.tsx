import AdminModelAPI from "../../Utils/ModelAPI";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import ProbeRecentProblemsUtil, {
  GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE,
} from "Common/Types/Probe/ProbeRecentProblems";
import ProbeRecentProblemsCards, {
  ProbeRecentProblemsOfProbe,
} from "Common/UI/Components/Probe/ProbeRecentProblemsCards";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Probe from "Common/Models/DatabaseModels/Probe";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHAT WENT WRONG ON THE GLOBAL PROBES, ON HEALTH > GLOBAL PROBES (#12964).
 *
 * Each global probe's replicas send, with their check-ins, the warnings and
 * errors they logged, each time they could not reach OneUptime and where
 * their requests stalled, and the settings they started with; OneUptime
 * keeps them for 24 hours (Types/Probe/ProbeRecentProblems). Under the
 * fleet's table (#13563), Recent Problems names each global probe that had
 * one, and Startup Settings shows each one's, read for a master admin
 * (GET /probe/:id/global-recent-problems). Nothing is drawn while there is
 * no global probe: the fleet's table above says so.
 */

export const getGlobalProbeRecentProblemsRoute: (probeId: string) => string = (
  probeId: string,
): string => {
  return `/probe/${probeId}${GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE}`;
};

// One global probe's, under its name; why not, when it could not be read.
export const readGlobalProbeRecentProblems: (
  probe: Probe,
) => Promise<ProbeRecentProblemsOfProbe> = async (
  probe: Probe,
): Promise<ProbeRecentProblemsOfProbe> => {
  const probeId: string = probe._id?.toString() || "";
  const probeName: string = probe.name || probeId;

  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          getGlobalProbeRecentProblemsRoute(probeId),
        ),
      });

    if (response instanceof HTTPErrorResponse || response.isFailure()) {
      return {
        key: probeId,
        probeName,
        problems: null,
        error: API.getFriendlyMessage(response),
      };
    }

    return {
      key: probeId,
      probeName,
      problems: ProbeRecentProblemsUtil.fromAnswer(response.data),
    };
  } catch (err) {
    return {
      key: probeId,
      probeName,
      problems: null,
      error: API.getFriendlyMessage(err),
    };
  }
};

const GlobalProbeRecentProblems: FunctionComponent = (): ReactElement => {
  const [probes, setProbes] = useState<Array<ProbeRecentProblemsOfProbe>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  useEffect(() => {
    let isCurrent: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      let read: Array<ProbeRecentProblemsOfProbe>;

      try {
        const list: ListResult<Probe> = await AdminModelAPI.getList<Probe>({
          modelType: Probe,
          query: {
            projectId: new IsNull(),
            isGlobalProbe: true,
          },
          select: {
            _id: true,
            name: true,
          },
          sort: {
            name: SortOrder.Ascending,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
        });

        read = await Promise.all(list.data.map(readGlobalProbeRecentProblems));
      } catch (err) {
        read = [
          {
            key: "global-probes",
            problems: null,
            error: API.getFriendlyMessage(err),
          },
        ];
      }

      if (isCurrent) {
        setProbes(read);
        setIsLoading(false);
      }
    };

    void load();

    return () => {
      isCurrent = false;
    };
  }, []);

  if (!isLoading && probes.length === 0) {
    return <></>;
  }

  return (
    <ProbeRecentProblemsCards
      isFleet={true}
      isLoading={isLoading}
      probes={probes}
    />
  );
};

export default GlobalProbeRecentProblems;
