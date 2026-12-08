import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentAlert from "../../../Models/DatabaseModels/IncidentAlert";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Project from "../../../Models/DatabaseModels/Project";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import IncidentAlertService, {
  areAllLinkedAlertsResolved,
  readResolveIncidentWhenAllLinkedAlertsResolved,
} from "../../../Server/Services/IncidentAlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import ProjectService from "../../../Server/Services/ProjectService";

function makeAlertState(
  name: string,
  order: number,
  isResolved: boolean,
): AlertState {
  const s: AlertState = new AlertState();
  s._id = ObjectID.generate().toString();
  s.name = name;
  s.order = order;
  s.isResolvedState = isResolved;
  return s;
}

function makeIncidentState(
  name: string,
  order: number,
  isResolved: boolean,
): IncidentState {
  const s: IncidentState = new IncidentState();
  s._id = ObjectID.generate().toString();
  s.name = name;
  s.order = order;
  s.isResolvedState = isResolved;
  return s;
}

describe("IncidentAlert linkedAlertCount and opt-in auto-resolve", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("pure helpers", () => {
    test("readResolveIncidentWhenAllLinkedAlertsResolved defaults to false unless explicitly true", () => {
      expect(readResolveIncidentWhenAllLinkedAlertsResolved(null)).toBe(false);
      expect(readResolveIncidentWhenAllLinkedAlertsResolved(undefined)).toBe(
        false,
      );
      expect(readResolveIncidentWhenAllLinkedAlertsResolved({})).toBe(false);
      expect(
        readResolveIncidentWhenAllLinkedAlertsResolved({
          resolveIncidentWhenAllLinkedAlertsResolved: false,
        }),
      ).toBe(false);
      expect(
        readResolveIncidentWhenAllLinkedAlertsResolved({
          resolveIncidentWhenAllLinkedAlertsResolved: true,
        }),
      ).toBe(true);
    });

    test("areAllLinkedAlertsResolved requires at least one alert and every alert at or past resolved order", () => {
      expect(
        areAllLinkedAlertsResolved({
          linkedAlertIds: [],
          alertStateOrderByAlertId: new Map(),
          resolvedAlertStateOrder: 3,
        }),
      ).toBe(false);

      expect(
        areAllLinkedAlertsResolved({
          linkedAlertIds: ["a1", "a2"],
          alertStateOrderByAlertId: new Map([
            ["a1", 3],
            ["a2", 2],
          ]),
          resolvedAlertStateOrder: 3,
        }),
      ).toBe(false);

      expect(
        areAllLinkedAlertsResolved({
          linkedAlertIds: ["a1", "a2"],
          alertStateOrderByAlertId: new Map([
            ["a1", 3],
            ["a2", undefined],
          ]),
          resolvedAlertStateOrder: 3,
        }),
      ).toBe(false);

      expect(
        areAllLinkedAlertsResolved({
          linkedAlertIds: ["a1", "a2"],
          alertStateOrderByAlertId: new Map([
            ["a1", 3],
            ["a2", 4],
          ]),
          resolvedAlertStateOrder: 3,
        }),
      ).toBe(true);
    });
  });

  describe("refreshLinkedAlertCount", () => {
    test("updates Incident.linkedAlertCount from live IncidentAlert count", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const incidentId: ObjectID = ObjectID.generate();

      jest
        .spyOn(IncidentAlertService, "countBy")
        .mockResolvedValue(new PositiveNumber(7));

      let writtenSet: Record<string, unknown> | undefined;
      jest.spyOn(IncidentService, "getRepository").mockReturnValue({
        createQueryBuilder: () => {
          return {
            update: () => {
              return {
                set: (values: Record<string, unknown>) => {
                  writtenSet = values;
                  return {
                    where: () => {
                      return {
                        andWhere: () => {
                          return {
                            execute: async () => {
                              return { affected: 1 };
                            },
                          };
                        },
                      };
                    },
                  };
                },
              };
            },
          };
        },
      } as never);

      const count: number = await IncidentAlertService.refreshLinkedAlertCount({
        projectId: projectId,
        incidentId: incidentId,
      });

      expect(count).toBe(7);
      expect(writtenSet).toEqual({ linkedAlertCount: 7 });
    });
  });

  describe("resolveLinkedIncidentsIfAllAlertsResolved", () => {
    test("does nothing when project switch is off (default)", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const alertId: ObjectID = ObjectID.generate();

      const project: Project = new Project();
      project.resolveIncidentWhenAllLinkedAlertsResolved = false;

      jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);
      const findLinksSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        IncidentAlertService,
        "findBy",
      );

      const resolved: Array<ObjectID> =
        await IncidentAlertService.resolveLinkedIncidentsIfAllAlertsResolved({
          projectId: projectId,
          alertId: alertId,
        });

      expect(resolved).toEqual([]);
      expect(findLinksSpy).not.toHaveBeenCalled();
    });

    test("resolves an open incident only when all linked alerts are resolved, and leaves incidents with any open alert untouched", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const alert1Id: ObjectID = ObjectID.generate();
      const alert2Id: ObjectID = ObjectID.generate();
      const alert3Id: ObjectID = ObjectID.generate();
      const incAllResolvedId: ObjectID = ObjectID.generate();
      const incStillOpenId: ObjectID = ObjectID.generate();

      const project: Project = new Project();
      project.resolveIncidentWhenAllLinkedAlertsResolved = true;

      const alertOpen: AlertState = makeAlertState("Identified", 1, false);
      const alertResolved: AlertState = makeAlertState("Resolved", 3, true);
      const incOpen: IncidentState = makeIncidentState("Identified", 1, false);
      const incResolved: IncidentState = makeIncidentState("Resolved", 3, true);

      const incAllResolved: Incident = new Incident();
      incAllResolved._id = incAllResolvedId.toString();
      incAllResolved.currentIncidentStateId = incOpen.id!;
      incAllResolved.isPrivate = false;
      incAllResolved.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated =
        true;

      const incStillOpen: Incident = new Incident();
      incStillOpen._id = incStillOpenId.toString();
      incStillOpen.currentIncidentStateId = incOpen.id!;
      incStillOpen.isPrivate = false;

      const linkA1Inc1: IncidentAlert = new IncidentAlert();
      linkA1Inc1.incidentId = incAllResolvedId;
      linkA1Inc1.alertId = alert1Id;

      const linkA2Inc1: IncidentAlert = new IncidentAlert();
      linkA2Inc1.incidentId = incAllResolvedId;
      linkA2Inc1.alertId = alert2Id;

      const linkA1Inc2: IncidentAlert = new IncidentAlert();
      linkA1Inc2.incidentId = incStillOpenId;
      linkA1Inc2.alertId = alert1Id;

      const linkA3Inc2: IncidentAlert = new IncidentAlert();
      linkA3Inc2.incidentId = incStillOpenId;
      linkA3Inc2.alertId = alert3Id;

      const a1: Alert = new Alert();
      a1._id = alert1Id.toString();
      a1.currentAlertStateId = alertResolved.id!;

      const a2: Alert = new Alert();
      a2._id = alert2Id.toString();
      a2.currentAlertStateId = alertResolved.id!;

      const a3: Alert = new Alert();
      a3._id = alert3Id.toString();
      a3.currentAlertStateId = alertOpen.id!;

      jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);
      jest
        .spyOn(IncidentAlertService, "findBy")
        .mockResolvedValueOnce([linkA1Inc1, linkA1Inc2])
        .mockResolvedValueOnce([
          linkA1Inc1,
          linkA2Inc1,
          linkA1Inc2,
          linkA3Inc2,
        ]);
      jest
        .spyOn(IncidentStateService, "getAllIncidentStates")
        .mockResolvedValue([incOpen, incResolved]);
      jest
        .spyOn(AlertStateService, "getAllAlertStates")
        .mockResolvedValue([alertOpen, alertResolved]);
      jest
        .spyOn(IncidentService, "findBy")
        .mockResolvedValue([incAllResolved, incStillOpen]);
      jest.spyOn(AlertService, "findBy").mockResolvedValue([a1, a2, a3]);

      const changeStateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(IncidentService, "changeIncidentState")
        .mockResolvedValue(undefined);

      const resolved: Array<ObjectID> =
        await IncidentAlertService.resolveLinkedIncidentsIfAllAlertsResolved({
          projectId: projectId,
          alertId: alert1Id,
        });

      expect(
        resolved.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([incAllResolvedId.toString()]);
      expect(changeStateSpy).toHaveBeenCalledTimes(1);
      expect(changeStateSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: projectId,
          incidentId: incAllResolvedId,
          incidentStateId: incResolved.id,
          shouldNotifyStatusPageSubscribers: true,
        }),
      );
    });
  });
});
