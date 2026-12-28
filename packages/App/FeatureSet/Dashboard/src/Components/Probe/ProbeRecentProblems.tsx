import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import ProbeRecentProblemsUtil, {
  PROBE_RECENT_PROBLEMS_ROUTE,
  ProbeRecentProblems,
} from "Common/Types/Probe/ProbeRecentProblems";
import ProbeRecentProblemsCards from "Common/UI/Components/Probe/ProbeRecentProblemsCards";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHAT WENT WRONG ON A CUSTOM PROBE, ON ITS PAGE (#12964).
 *
 * What the probe logged was on its host only. Its replicas now send, with
 * their check-ins, the warnings and errors they logged, each time they
 * could not reach OneUptime and where their requests stalled, and the
 * settings they started with, and OneUptime keeps them for 24 hours
 * (GET /probe/:id/recent-problems, Types/Probe/ProbeRecentProblems). The
 * page shows them under Recent Problems and Startup Settings
 * (ProbeRecentProblemsCards) - to the project's owners and admins only,
 * as the server answers them: a probe's log can name what its monitors
 * check. For anyone else the page draws neither card: once the permission
 * snapshot says so, or when the server refuses them.
 */

// Who reads them, as the server checks.
export const PROBE_RECENT_PROBLEMS_READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
];

export const getProbeRecentProblemsRoute: (probeId: string) => string = (
  probeId: string,
): string => {
  return `/probe/${probeId}${PROBE_RECENT_PROBLEMS_ROUTE}`;
};

// The statuses of an answer that refuses them to this reader.
const REFUSED_STATUSES: ReadonlyArray<number> = [401, 403, 422];

/*
 * Whether this reader may read them: a master admin, a Project Owner or a
 * Project Admin. Before the permission snapshot lands, the server decides.
 */
export const mayReadProbeRecentProblems: () => boolean = (): boolean => {
  return (
    !PermissionGate.hasPermissionSnapshot() ||
    PermissionGate.holdsAnyOf(PROBE_RECENT_PROBLEMS_READERS)
  );
};

export interface ComponentProps {
  probeId: ObjectID;
}

const ProbeRecentProblemsElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const mayRead: boolean = mayReadProbeRecentProblems();
  const probeId: string = props.probeId.toString();
  const [problems, setProblems] = useState<ProbeRecentProblems | null>(null);
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefused, setIsRefused] = useState<boolean>(false);

  useEffect(() => {
    if (!mayRead) {
      return;
    }

    let isCurrent: boolean = true;

    const read: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromURL(APP_API_URL).addRoute(
              getProbeRecentProblemsRoute(probeId),
            ),
            headers: ModelAPI.getCommonHeaders(),
          });

        if (!isCurrent) {
          return;
        }

        if (
          response instanceof HTTPErrorResponse &&
          REFUSED_STATUSES.includes(response.statusCode)
        ) {
          setIsRefused(true);
          return;
        }

        if (response instanceof HTTPErrorResponse || response.isFailure()) {
          setError(API.getFriendlyMessage(response));
          return;
        }

        setProblems(ProbeRecentProblemsUtil.fromAnswer(response.data));
        setError("");
      } catch (err) {
        if (!isCurrent) {
          return;
        }

        if (
          err instanceof HTTPErrorResponse &&
          REFUSED_STATUSES.includes(err.statusCode)
        ) {
          setIsRefused(true);
        } else {
          setError(API.getFriendlyMessage(err));
        }
      } finally {
        if (isCurrent) {
          setIsLoading(false);
        }
      }
    };

    void read();

    return () => {
      isCurrent = false;
    };
  }, [probeId, mayRead]);

  if (!mayRead || isRefused) {
    return <></>;
  }

  return (
    <ProbeRecentProblemsCards
      isLoading={isLoading}
      probes={[
        {
          key: probeId,
          problems: problems,
          error: error || undefined,
        },
      ]}
    />
  );
};

export default ProbeRecentProblemsElement;
