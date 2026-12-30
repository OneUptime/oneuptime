import React, { useEffect, useRef, useState } from "react";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Query from "Common/Types/BaseDatabase/Query";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import DashboardWidgetIds from "Common/Utils/Dashboard/DashboardWidgetIds";
import { translateRecordName } from "Common/Utils/DefaultRecordNames";
import NotOperationalMonitorQuery from "Common/Utils/Monitor/NotOperationalMonitorQuery";
import { StateListType } from "Common/Utils/StateListType";
import DashboardResourceList from "./DashboardResourceList";

/*
 * THE STATUS OF THE MONITOR A WIDGET FOLLOWS (issue #16498).
 *
 * A Value or a chart widget can follow one monitor (`statusMonitorId`):
 * while that monitor is not operational the widget says its status, in its
 * color, and it goes back by itself once the monitor recovers. "Not
 * operational" is the rule every list and count of such monitors reads
 * (NotOperationalMonitorQuery): an archived monitor, and one whose
 * monitoring is off, say nothing.
 *
 * It is read with the widget's own numbers: once drawn, and again on each
 * refresh the widget is handed. A read that fails keeps what the last one
 * said, so a network that blinks does not turn a red widget back.
 *
 * On a public dashboard the page knows that its widget follows a monitor,
 * and not which: it asks by the widget, and the server reads the one monitor
 * the stored widget names, and answers its status alone.
 */
export interface FollowedMonitorStatus {
  // In the reader's words: "Offline".
  name: string;
  color: string | null;
}

export interface FollowedMonitor {
  // Whether the widget follows a monitor at all.
  isFollowed: boolean;
  // Null while the monitor is operational, or none is followed.
  status: FollowedMonitorStatus | null;
  /*
   * Until the first answer lands, or fails: the widget has nothing to say
   * yet, rather than a number in its everyday look that turns red.
   */
  isFirstRead: boolean;
}

interface MonitorStatusRead {
  // The monitor it was read of: another one's status is never drawn.
  monitorId: string;
  // As the project named it.
  status: FollowedMonitorStatus | null;
}

const useFollowedMonitorStatus: (data: {
  monitorId: unknown;
  componentId: ObjectID;
  refreshTick: number | undefined;
}) => FollowedMonitor = (data: {
  /*
   * The setting as stored: text, or an ObjectID's JSON. On a public
   * dashboard, a word that says there is one.
   */
  monitorId: unknown;
  componentId: ObjectID;
  refreshTick: number | undefined;
}): FollowedMonitor => {
  const translator: Translator = useTranslator();
  const [lastRead, setLastRead] = useState<MonitorStatusRead | null>(null);
  // Only the newest read may say what is drawn.
  const requestVersion: React.MutableRefObject<number> = useRef<number>(0);

  const monitorId: string =
    DashboardWidgetIds.readId(data.monitorId)?.trim() || "";
  const componentId: string = data.componentId.toString();

  useEffect(() => {
    const version: number = ++requestVersion.current;

    const readStatus: () => Promise<void> = async (): Promise<void> => {
      if (!monitorId) {
        return;
      }

      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      let status: FollowedMonitorStatus | null = null;
      let hasFailed: boolean = false;

      try {
        if (!projectId && !DashboardResourceList.isPublic()) {
          throw new BadDataException("No project selected.");
        }

        const result: ListResult<Monitor> = await ModelAPI.getList<Monitor>({
          modelType: Monitor,
          requestOptions: DashboardResourceList.getRequestOptions(
            "monitor-status",
            { componentId: new ObjectID(componentId) },
          ),
          query: {
            _id: monitorId,
            projectId: projectId,
            ...NotOperationalMonitorQuery.getQuery(projectId),
          } as Query<Monitor>,
          limit: 1,
          skip: 0,
          select: {
            currentMonitorStatus: { name: true, color: true },
          },
          sort: {},
        });
        const monitor: Monitor | undefined = result.data[0];

        if (monitor) {
          status = {
            // A status always has a name; without one it is still not up.
            name: monitor.currentMonitorStatus?.name || "",
            color: monitor.currentMonitorStatus?.color?.toString() || null,
          };
        }
      } catch {
        hasFailed = true;
      }

      if (version !== requestVersion.current) {
        return;
      }

      setLastRead((previous: MonitorStatusRead | null): MonitorStatusRead => {
        if (hasFailed && previous && previous.monitorId === monitorId) {
          return previous;
        }

        return { monitorId: monitorId, status: status };
      });
    };

    void readStatus();
  }, [monitorId, componentId, data.refreshTick]);

  // What was read of this monitor: nothing yet of one just picked.
  const read: MonitorStatusRead | null =
    monitorId && lastRead?.monitorId === monitorId ? lastRead : null;
  const status: FollowedMonitorStatus | null = read?.status || null;

  return {
    isFollowed: Boolean(monitorId),
    status: status
      ? {
          name: status.name
            ? translateRecordName(
                translator,
                StateListType.MonitorStatus,
                status.name,
              )
            : translator.translateText("Not Operational") || "",
          color: status.color,
        }
      : null,
    isFirstRead: Boolean(monitorId) && !read,
  };
};

export default useFollowedMonitorStatus;
