import { APP_API_URL, BILLING_ENABLED } from "../Config";
import API from "./API/API";
import ProjectUtil from "./Project";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../Types/API/HTTPMethod";
import HTTPResponse from "../../Types/API/HTTPResponse";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import { JSONObject } from "../../Types/JSON";
import ProjectServerImpact, {
  PROJECT_SERVER_IMPACT_API_PATH,
  ProjectServerImpactAnswer,
  SERVER_IMPACT_READ_AGAIN_MS,
  SERVER_IMPACT_READ_AGAIN_SHOWN_MS,
  ServerImpactArea,
  ServerImpactSince,
} from "../../Types/ServerSending/ProjectServerImpact";
import { useEffect, useState } from "react";

/*
 * WHETHER THIS SERVER IS BEHIND, AS A PROJECT'S PAGE READS IT (#12798).
 *
 * From GET /project-server-impact (Types/ServerSending/ProjectServerImpact),
 * for any member of the project. Asked when a page it is about opens, then
 * again every five seconds while it is so - it goes within ten seconds of
 * the server's answer changing, without a reload - and every minute while
 * it is not. Never asked on OneUptime Cloud.
 */
export class ProjectServerImpactLoader {
  // The project's answer; null when it cannot be read.
  public static async read(
    projectId: string,
  ): Promise<ProjectServerImpactAnswer | null> {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.fetch<JSONObject>({
          method: HTTPMethod.GET,
          url: URL.fromURL(APP_API_URL).addRoute(
            new Route(PROJECT_SERVER_IMPACT_API_PATH),
          ),
          headers: { tenantid: projectId },
        });

      if (!response.isSuccess()) {
        return null;
      }

      return ProjectServerImpact.parse(response.data);
    } catch {
      // Not known: the page says nothing, as it always did.
      return null;
    }
  }
}

/*
 * Since when the server has been behind on what `area` is about, for the
 * current project; null while it is not, while that is not known, with no
 * area or project, and on OneUptime Cloud.
 */
export const useServerImpact: (
  area: ServerImpactArea | null,
) => ServerImpactSince | null = (
  area: ServerImpactArea | null,
): ServerImpactSince | null => {
  const projectId: string = ProjectUtil.getCurrentProjectId()?.toString() || "";
  const [since, setSince] = useState<ServerImpactSince | null>(null);

  useEffect(() => {
    let isCurrent: boolean = true;
    let timer: ReturnType<typeof setTimeout> | null = null;

    setSince(null);

    if (!area || !projectId || BILLING_ENABLED) {
      return () => {
        isCurrent = false;
      };
    }

    const read: () => void = (): void => {
      ProjectServerImpactLoader.read(projectId)
        .then((answer: ProjectServerImpactAnswer | null): void => {
          if (!isCurrent) {
            return;
          }

          const now: ServerImpactSince | null = answer?.[area] || null;

          setSince(
            (current: ServerImpactSince | null): ServerImpactSince | null => {
              return current?.since === now?.since ? current : now;
            },
          );

          timer = setTimeout(
            read,
            now
              ? SERVER_IMPACT_READ_AGAIN_SHOWN_MS
              : SERVER_IMPACT_READ_AGAIN_MS,
          );
        })
        .catch((): void => {
          // read() never rejects; nothing to say if it did.
        });
    };

    read();

    return () => {
      isCurrent = false;

      if (timer) {
        clearTimeout(timer);
      }
    };
  }, [area, projectId]);

  return since;
};
