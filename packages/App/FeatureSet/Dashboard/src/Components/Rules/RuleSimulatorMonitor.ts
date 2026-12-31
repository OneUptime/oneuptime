import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * THE MONITOR A SAMPLE EVENT IS RAISED ON, READ WHEN IT IS PICKED (#12434).
 *
 * A rules hub's simulator matches rules on the sample's monitor: by its id,
 * its name, its description, its type and its labels. The hub used to read
 * every monitor of the project, with its description and a join of its labels,
 * every time it opened, for a picker nobody might use - several MB on a
 * large project, and silently short past the 10,000 a list returns. The
 * picker searches the server now (EntityDropdown), and the one monitor
 * picked is read here, with what the rules read of it.
 */
export interface RulesHubMonitorOption {
  id: string;
  name: string;
  description?: string | undefined;
  monitorType?: string | undefined;
  labelIds: Array<string>;
}

type ReadRuleSimulatorMonitorFunction = (
  monitorId: string,
) => Promise<RulesHubMonitorOption | null>;

// The monitor, or null when it is no longer there or cannot be read.
export const readRuleSimulatorMonitor: ReadRuleSimulatorMonitorFunction =
  async (monitorId: string): Promise<RulesHubMonitorOption | null> => {
    const monitor: Monitor | null = await ModelAPI.getItem<Monitor>({
      modelType: Monitor,
      id: new ObjectID(monitorId),
      select: {
        _id: true,
        name: true,
        description: true,
        monitorType: true,
        labels: { _id: true },
      },
    });

    if (!monitor) {
      return null;
    }

    return {
      id: monitor._id?.toString() || monitorId,
      name: monitor.name || "",
      description: monitor.description,
      monitorType: monitor.monitorType,
      labelIds: (monitor.labels || [])
        .map((label: Label): string => {
          return label._id?.toString() || "";
        })
        .filter((id: string): boolean => {
          return id.length > 0;
        }),
    };
  };
