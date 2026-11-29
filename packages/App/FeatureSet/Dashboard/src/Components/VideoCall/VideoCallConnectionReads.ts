import VideoCallConnection from "Common/Models/DatabaseModels/VideoCallConnection";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";

/*
 * WHAT THE DASHBOARD READS OF A VIDEO CALL CONNECTION, FOR EVERY READER
 * (#11615).
 *
 * Everyone who starts a call for an incident or an alert may see that a
 * connection exists, by its name and provider. How it is set up is read
 * only by the people who look after the project's settings
 * (VideoCallConnection's settingsReadPermissions): the account it signed in
 * as (connectedAccount), and its configuration (config: the account, app
 * and user ids, a standing bridge's link). Neither is ever widened: it says
 * whose account every meeting is created as.
 *
 * The server refuses a whole read that selects one column its reader may
 * not read (SelectPermission). Asked of every reader, a Project Member's
 * rules had no connections to start a call with - each rule's card said
 * its connection no longer existed - and someone who may connect a
 * provider but not read its account was never told the provider was
 * connected. So each is asked for only when PermissionGate.canReadColumn
 * says the reader may, decided as the read goes out. Until the permission
 * snapshot lands neither is asked for (canReadColumn fails closed), and the
 * connections are named as for a reader who may not read them.
 */

// Whether a read of video call connections asks for how they are set up: their configuration.
export function readsVideoCallConnectionConfig(): boolean {
  return PermissionGate.canReadColumn(new VideoCallConnection(), "config");
}

// Whether a read of a video call connection asks for the account it signed in as.
export function readsVideoCallConnectedAccount(): boolean {
  return PermissionGate.canReadColumn(
    new VideoCallConnection(),
    "connectedAccount",
  );
}

/*
 * The connection a sign-in made, for the notice the Video Calls page shows
 * once it is back: its name and provider, and the account it signed in as
 * for a reader who may read it. Without the account the notice says the
 * provider is connected all the same.
 */
export async function readConnectedVideoCallConnection(
  id: ObjectID,
): Promise<VideoCallConnection | null> {
  return await ModelAPI.getItem<VideoCallConnection>({
    modelType: VideoCallConnection,
    id: id,
    select: {
      name: true,
      provider: true,
      ...(readsVideoCallConnectedAccount() ? { connectedAccount: true } : {}),
    },
  });
}

/*
 * The connections a notification rule's video call can be held with, by
 * name: and a standing link's own address for a reader who may read it,
 * which only picks the mark a Custom Link is drawn with
 * (VideoCallProviderLogo). Without it, a Custom Link is drawn with its own.
 */
export async function readRuleVideoCallConnections(
  projectId: ObjectID,
): Promise<Array<VideoCallConnection>> {
  const connections: ListResult<VideoCallConnection> =
    await ModelAPI.getList<VideoCallConnection>({
      modelType: VideoCallConnection,
      query: {
        projectId: projectId,
      },
      select: {
        _id: true,
        name: true,
        provider: true,
        ...(readsVideoCallConnectionConfig() ? { config: true } : {}),
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      sort: {
        name: SortOrder.Ascending,
      },
    });

  return connections.data;
}
