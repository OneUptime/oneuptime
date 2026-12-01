import { describe, expect, test } from "@jest/globals";
import IncidentDeclaredByHandStart from "../../../Types/Incident/IncidentDeclaredByHandStart";
import IncidentOnCallPolicyRequirement, {
  INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES,
  REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN,
} from "../../../Types/Incident/IncidentOnCallPolicyRequirement";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import ObjectID from "../../../Types/ObjectID";
import { StartingStage } from "../../../Utils/StartingStage";

describe("IncidentOnCallPolicyRequirement", () => {
  test("exports the Project column name and clear error messages", () => {
    expect(REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN).toBe(
      "requireOnCallPolicyWhenDeclaringIncident",
    );
    expect(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy.length,
    ).toBeGreaterThan(20);
    expect(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.noActivePolicyToTurnOn
        .length,
    ).toBeGreaterThan(20);
    expect(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn
        .length,
    ).toBeGreaterThan(20);
  });

  describe("isOn", () => {
    test("is true only when explicitly enabled on the project", () => {
      expect(
        IncidentOnCallPolicyRequirement.isOn({
          requireOnCallPolicyWhenDeclaringIncident: true,
        }),
      ).toBe(true);

      const project: Project = new Project();
      project.requireOnCallPolicyWhenDeclaringIncident = true;
      expect(IncidentOnCallPolicyRequirement.isOn(project)).toBe(true);
    });

    test("is false when disabled, unset, null or unreadable", () => {
      expect(
        IncidentOnCallPolicyRequirement.isOn({
          requireOnCallPolicyWhenDeclaringIncident: false,
        }),
      ).toBe(false);
      expect(
        IncidentOnCallPolicyRequirement.isOn({
          requireOnCallPolicyWhenDeclaringIncident: null,
        }),
      ).toBe(false);
      expect(IncidentOnCallPolicyRequirement.isOn({})).toBe(false);
      expect(IncidentOnCallPolicyRequirement.isOn(null)).toBe(false);
      expect(IncidentOnCallPolicyRequirement.isOn(undefined)).toBe(false);
      expect(IncidentOnCallPolicyRequirement.isOn(new Project())).toBe(false);
    });
  });

  describe("isRequiredForDeclaration", () => {
    test("is required only when the switch is on and the incident starts open", () => {
      expect(
        IncidentOnCallPolicyRequirement.isRequiredForDeclaration({
          isSwitchOn: true,
          startingStage: StartingStage.Open,
        }),
      ).toBe(true);
    });

    test("is not required when the switch is off, regardless of starting stage", () => {
      for (const stage of [
        StartingStage.Open,
        StartingStage.Acknowledged,
        StartingStage.Resolved,
      ]) {
        expect(
          IncidentOnCallPolicyRequirement.isRequiredForDeclaration({
            isSwitchOn: false,
            startingStage: stage,
          }),
        ).toBe(false);
      }
    });

    test("is not required for incidents starting already acknowledged or resolved", () => {
      expect(
        IncidentOnCallPolicyRequirement.isRequiredForDeclaration({
          isSwitchOn: true,
          startingStage: StartingStage.Acknowledged,
        }),
      ).toBe(false);
      expect(
        IncidentOnCallPolicyRequirement.isRequiredForDeclaration({
          isSwitchOn: true,
          startingStage: StartingStage.Resolved,
        }),
      ).toBe(false);
    });
  });

  describe("isSatisfied", () => {
    test("rejects open declarations with zero policies when switch is on", () => {
      expect(
        IncidentOnCallPolicyRequirement.isSatisfied({
          isSwitchOn: true,
          startingStage: StartingStage.Open,
          onCallPolicyCount: 0,
        }),
      ).toBe(false);
    });

    test("accepts open declarations with one or more policies when switch is on", () => {
      expect(
        IncidentOnCallPolicyRequirement.isSatisfied({
          isSwitchOn: true,
          startingStage: StartingStage.Open,
          onCallPolicyCount: 1,
        }),
      ).toBe(true);
      expect(
        IncidentOnCallPolicyRequirement.isSatisfied({
          isSwitchOn: true,
          startingStage: StartingStage.Open,
          onCallPolicyCount: 3,
        }),
      ).toBe(true);
    });

    test("accepts acknowledged or resolved declarations with zero policies even when switch is on", () => {
      expect(
        IncidentOnCallPolicyRequirement.isSatisfied({
          isSwitchOn: true,
          startingStage: StartingStage.Acknowledged,
          onCallPolicyCount: 0,
        }),
      ).toBe(true);
      expect(
        IncidentOnCallPolicyRequirement.isSatisfied({
          isSwitchOn: true,
          startingStage: StartingStage.Resolved,
          onCallPolicyCount: 0,
        }),
      ).toBe(true);
    });

    test("accepts open declarations with zero policies when switch is off", () => {
      expect(
        IncidentOnCallPolicyRequirement.isSatisfied({
          isSwitchOn: false,
          startingStage: StartingStage.Open,
          onCallPolicyCount: 0,
        }),
      ).toBe(true);
    });
  });

  describe("countOnCallPolicies", () => {
    test("counts unique valid references across strings, ObjectIDs and models", () => {
      const id1: ObjectID = ObjectID.generate();
      const id2: ObjectID = ObjectID.generate();
      const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
      policy.id = id1;

      expect(
        IncidentOnCallPolicyRequirement.countOnCallPolicies([
          policy,
          id1.toString(),
          { _id: id2.toString() },
          null,
          "",
          {},
        ]),
      ).toBe(2);
      expect(IncidentOnCallPolicyRequirement.countOnCallPolicies([])).toBe(0);
      expect(
        IncidentOnCallPolicyRequirement.countOnCallPolicies(undefined),
      ).toBe(0);
    });
  });

  describe("interaction with IncidentDeclaredByHandStart", () => {
    test("never starts acknowledged when on-call policy is required", () => {
      expect(
        IncidentDeclaredByHandStart.startsAcknowledged({
          isSwitchOn: true,
          isOnCallPolicyRequired: true,
          hasStartingState: false,
          onCallPolicyCount: 0,
        }),
      ).toBe(false);

      expect(
        IncidentDeclaredByHandStart.startsAcknowledged({
          isSwitchOn: true,
          isOnCallPolicyRequired: false,
          hasStartingState: false,
          onCallPolicyCount: 0,
        }),
      ).toBe(true);
    });
  });
});
