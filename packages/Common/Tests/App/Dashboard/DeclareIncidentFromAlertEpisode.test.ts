import { afterEach, describe, expect, jest, test } from "@jest/globals";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import User from "../../../UI/Utils/User";
import {
  DECLARE_INCIDENT_FROM_ALERT_EPISODE_BUTTON_ID,
  getDeclareIncidentFromAlertEpisodeAction,
  openDeclareIncidentFromAlertEpisode,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/DeclareIncidentFromAlertEpisode";
import { EventPanelAction } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";

function grant(permissions: Array<Permission>): void {
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
  jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue(permissions);
  jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue(null);
  jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);
}

describe("DeclareIncidentFromAlertEpisode", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns an enabled Declare Incident action when caller can create incidents and links", () => {
    grant([Permission.ProjectOwner]);

    const episodeId: ObjectID = ObjectID.generate();
    const action: EventPanelAction | null =
      getDeclareIncidentFromAlertEpisodeAction(episodeId);

    expect(action).not.toBeNull();
    expect(action?.id).toBe(DECLARE_INCIDENT_FROM_ALERT_EPISODE_BUTTON_ID);
    expect(action?.label).toBe("Declare Incident");
    expect(action?.isDisabled).toBeFalsy();
  });

  test("returns a locked action with tooltip when caller lacks incident create permission", () => {
    grant([Permission.Viewer]);

    const episodeId: ObjectID = ObjectID.generate();
    const action: EventPanelAction | null =
      getDeclareIncidentFromAlertEpisodeAction(episodeId);

    expect(action).not.toBeNull();
    expect(action?.isDisabled).toBe(true);
    expect(action?.tooltip).toBeTruthy();
  });

  test("openDeclareIncidentFromAlertEpisode navigates with all unique episode member alert IDs", async () => {
    const episodeId: ObjectID = ObjectID.generate();
    const alertA: ObjectID = ObjectID.generate();
    const alertB: ObjectID = ObjectID.generate();

    const m1: AlertEpisodeMember = new AlertEpisodeMember();
    m1.alertId = alertA;
    const m2: AlertEpisodeMember = new AlertEpisodeMember();
    m2.alertId = alertB;
    const m3: AlertEpisodeMember = new AlertEpisodeMember();
    m3.alertId = alertA;

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [m1, m2, m3],
      count: 3,
      limit: 50,
      skip: 0,
    } as unknown as ListResult<AlertEpisodeMember>);

    const navSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation(() => {});

    await openDeclareIncidentFromAlertEpisode(episodeId);

    expect(navSpy).toHaveBeenCalledTimes(1);
    const routeArg: string = navSpy.mock.calls[0]![0]!.toString();
    expect(routeArg).toContain(alertA.toString());
    expect(routeArg).toContain(alertB.toString());
  });

  test("openDeclareIncidentFromAlertEpisode falls back to plain Incident Create when episode has no alerts", async () => {
    const episodeId: ObjectID = ObjectID.generate();

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      limit: 50,
      skip: 0,
    } as unknown as ListResult<AlertEpisodeMember>);

    const navSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation(() => {});

    await openDeclareIncidentFromAlertEpisode(episodeId);

    expect(navSpy).toHaveBeenCalledTimes(1);
    const routeArg: string = navSpy.mock.calls[0]![0]!.toString();
    expect(routeArg).toContain("/incidents/create");
    expect(routeArg).not.toContain("alertIds=");
  });
});
