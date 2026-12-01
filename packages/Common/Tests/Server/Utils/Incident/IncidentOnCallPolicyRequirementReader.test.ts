import { afterEach, describe, expect, jest, test } from "@jest/globals";
import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../../Models/DatabaseModels/Project";
import OnCallDutyPolicyService from "../../../../Server/Services/OnCallDutyPolicyService";
import ProjectService from "../../../../Server/Services/ProjectService";
import IncidentOnCallPolicyRequirementReader from "../../../../Server/Utils/Incident/IncidentOnCallPolicyRequirementReader";
import logger from "../../../../Server/Utils/Logger";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES } from "../../../../Types/Incident/IncidentOnCallPolicyRequirement";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { StartingStage } from "../../../../Utils/StartingStage";

const PROJECT_ID: ObjectID = new ObjectID(
  "a1148800-0000-4000-8000-000000000001",
);

function makeProject(values: Partial<Project>): Project {
  return Object.assign(new Project(), {
    _id: PROJECT_ID.toString(),
    ...values,
  });
}

function makePolicy(id: string): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy.id = new ObjectID(id);
  return policy;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IncidentOnCallPolicyRequirementReader", () => {
  describe("isOn", () => {
    test("reads Project.requireOnCallPolicyWhenDeclaringIncident as root", async () => {
      const findSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({ requireOnCallPolicyWhenDeclaringIncident: true }),
        );

      expect(await IncidentOnCallPolicyRequirementReader.isOn(PROJECT_ID)).toBe(
        true,
      );
      expect(findSpy).toHaveBeenCalledWith({
        id: PROJECT_ID,
        select: { requireOnCallPolicyWhenDeclaringIncident: true },
        props: { isRoot: true },
      });
    });

    test("returns false and logs a warning if ProjectService throws", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockRejectedValue(new Error("db unavailable"));
      const warnSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(logger, "warn")
        .mockImplementation(() => {
          return undefined as never;
        });

      expect(await IncidentOnCallPolicyRequirementReader.isOn(PROJECT_ID)).toBe(
        false,
      );
      expect(warnSpy).toHaveBeenCalled();
    });
  });

  describe("readDeclareByHandSettings", () => {
    test("reads both declare-by-hand settings in a single Project query", async () => {
      const findSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({
            startIncidentsDeclaredByHandAcknowledged: true,
            requireOnCallPolicyWhenDeclaringIncident: true,
          }),
        );

      expect(
        await IncidentOnCallPolicyRequirementReader.readDeclareByHandSettings(
          PROJECT_ID,
        ),
      ).toEqual({
        isDeclaredByHandAcknowledged: true,
        isOnCallPolicyRequired: true,
      });

      expect(findSpy).toHaveBeenCalledTimes(1);
      expect(findSpy).toHaveBeenCalledWith({
        id: PROJECT_ID,
        select: {
          startIncidentsDeclaredByHandAcknowledged: true,
          requireOnCallPolicyWhenDeclaringIncident: true,
        },
        props: { isRoot: true },
      });
    });

    test("falls back to both false when reading the project fails", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockRejectedValue(new Error("timeout"));
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined as never;
      });

      expect(
        await IncidentOnCallPolicyRequirementReader.readDeclareByHandSettings(
          PROJECT_ID,
        ),
      ).toEqual({
        isDeclaredByHandAcknowledged: false,
        isOnCallPolicyRequired: false,
      });
    });
  });

  describe("assertOnCallPolicyIfRequired", () => {
    test("skips DB query when incident starts acknowledged or resolved", async () => {
      const findSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ProjectService,
        "findOneById",
      );

      await IncidentOnCallPolicyRequirementReader.assertOnCallPolicyIfRequired({
        projectId: PROJECT_ID,
        startingStage: StartingStage.Acknowledged,
        onCallPolicies: [],
      });

      await IncidentOnCallPolicyRequirementReader.assertOnCallPolicyIfRequired({
        projectId: PROJECT_ID,
        startingStage: StartingStage.Resolved,
        onCallPolicies: undefined,
      });

      expect(findSpy).not.toHaveBeenCalled();
    });

    test("skips DB query when at least one valid policy is supplied", async () => {
      const findSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ProjectService,
        "findOneById",
      );

      await IncidentOnCallPolicyRequirementReader.assertOnCallPolicyIfRequired({
        projectId: PROJECT_ID,
        startingStage: StartingStage.Open,
        onCallPolicies: [makePolicy("b1148800-0000-4000-8000-000000000001")],
      });

      expect(findSpy).not.toHaveBeenCalled();
    });

    test("throws BadDataException when switch is on, starting open, and no policy is supplied", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({ requireOnCallPolicyWhenDeclaringIncident: true }),
        );

      await expect(
        IncidentOnCallPolicyRequirementReader.assertOnCallPolicyIfRequired({
          projectId: PROJECT_ID,
          startingStage: StartingStage.Open,
          onCallPolicies: [],
        }),
      ).rejects.toThrow(
        new BadDataException(
          INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy,
        ),
      );
    });

    test("allows open declaration with zero policies when switch is off", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({ requireOnCallPolicyWhenDeclaringIncident: false }),
        );

      await expect(
        IncidentOnCallPolicyRequirementReader.assertOnCallPolicyIfRequired({
          projectId: PROJECT_ID,
          startingStage: StartingStage.Open,
          onCallPolicies: [],
        }),
      ).resolves.toBeUndefined();
    });
  });

  describe("assertCanTurnOn", () => {
    test("does nothing when not turning the switch on", async () => {
      const countSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        OnCallDutyPolicyService,
        "countBy",
      );

      await IncidentOnCallPolicyRequirementReader.assertCanTurnOn({
        projectIds: [PROJECT_ID],
        written: { requireOnCallPolicyWhenDeclaringIncident: false },
      });
      await IncidentOnCallPolicyRequirementReader.assertCanTurnOn({
        projectIds: [PROJECT_ID],
        written: {},
      });

      expect(countSpy).not.toHaveBeenCalled();
    });

    test("refuses turning on when project has zero active policies", async () => {
      const countSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(OnCallDutyPolicyService, "countBy")
        .mockResolvedValue(new PositiveNumber(0));

      await expect(
        IncidentOnCallPolicyRequirementReader.assertCanTurnOn({
          projectIds: [PROJECT_ID],
          written: { requireOnCallPolicyWhenDeclaringIncident: true },
        }),
      ).rejects.toThrow(
        new BadDataException(
          INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.noActivePolicyToTurnOn,
        ),
      );

      expect(countSpy).toHaveBeenCalledWith({
        query: {
          projectId: PROJECT_ID,
          isArchived: false,
        },
        props: {
          isRoot: true,
        },
      });
    });

    test("allows turning on when project has at least one active policy", async () => {
      jest
        .spyOn(OnCallDutyPolicyService, "countBy")
        .mockResolvedValue(new PositiveNumber(2));

      await expect(
        IncidentOnCallPolicyRequirementReader.assertCanTurnOn({
          projectIds: [PROJECT_ID],
          written: { requireOnCallPolicyWhenDeclaringIncident: true },
        }),
      ).resolves.toBeUndefined();
    });
  });

  describe("assertActivePoliciesRemain", () => {
    const POLICY_1: string = "b1148800-0000-4000-8000-000000000001";
    const POLICY_2: string = "b1148800-0000-4000-8000-000000000002";

    test("skips DB queries when excludedPolicyIds is empty", async () => {
      const projectSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ProjectService,
        "findOneById",
      );

      await IncidentOnCallPolicyRequirementReader.assertActivePoliciesRemain({
        projectId: PROJECT_ID,
        excludedPolicyIds: [],
      });

      expect(projectSpy).not.toHaveBeenCalled();
    });

    test("allows removing all policies when project switch is off", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({ requireOnCallPolicyWhenDeclaringIncident: false }),
        );
      const findSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        OnCallDutyPolicyService,
        "findBy",
      );

      await IncidentOnCallPolicyRequirementReader.assertActivePoliciesRemain({
        projectId: PROJECT_ID,
        excludedPolicyIds: [POLICY_1],
      });

      expect(findSpy).not.toHaveBeenCalled();
    });

    test("allows removing a policy when another active policy remains (bounded limit)", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({ requireOnCallPolicyWhenDeclaringIncident: true }),
        );
      const findSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(OnCallDutyPolicyService, "findBy")
        .mockResolvedValue([makePolicy(POLICY_1), makePolicy(POLICY_2)]);

      await IncidentOnCallPolicyRequirementReader.assertActivePoliciesRemain({
        projectId: PROJECT_ID,
        excludedPolicyIds: [POLICY_1],
      });

      expect(findSpy).toHaveBeenCalledWith({
        query: { projectId: PROJECT_ID, isArchived: false },
        select: { _id: true },
        limit: 2,
        skip: 0,
        props: { isRoot: true },
      });
    });

    test("refuses removing the last active policy while switch is on", async () => {
      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(
          makeProject({ requireOnCallPolicyWhenDeclaringIncident: true }),
        );
      jest
        .spyOn(OnCallDutyPolicyService, "findBy")
        .mockResolvedValue([makePolicy(POLICY_1)]);

      await expect(
        IncidentOnCallPolicyRequirementReader.assertActivePoliciesRemain({
          projectId: PROJECT_ID,
          excludedPolicyIds: [POLICY_1],
        }),
      ).rejects.toThrow(
        new BadDataException(
          INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn,
        ),
      );
    });
  });
});
