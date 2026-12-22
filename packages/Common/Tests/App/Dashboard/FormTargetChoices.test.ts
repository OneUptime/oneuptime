import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import FormTargetType, {
  FORM_TARGET_TYPES,
} from "../../../Types/Form/FormTargetType";
import IconProp from "../../../Types/Icon/IconProp";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import FormsCopy from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormsCopy";
import {
  FORM_TARGET_ICONS,
  getChangeTargetDescription,
  getCreateFormDisabledReason,
  getDefaultFormTargetToOffer,
  getFormTargetSetUpGate,
  getFormTargetsToOffer,
} from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/OnSubmit/FormTargetChoices";

/*
 * What a form can create, as the Dashboard offers the choice (#10760, #10943):
 * the Forms list's Create Form and the On Submit page's "What Each Submission
 * Creates".
 *
 *   - every target is set up only by someone who may create that kind of
 *     record, as the server asks (FormService.assertMaySetUpTarget): the
 *     Dashboard asks PermissionGate about creating an Incident, an Alert or
 *     a ScheduledMaintenance, and offers each choice unless it knows the
 *     answer is no - a snapshot not loaded yet leaves it to the server;
 *   - when Incident is refused, Create Form defaults to the first target
 *     the reader may set up; when all three are refused, Create Form locks
 *     with the reason;
 *   - the choices read as one choice of three, each with its product's own
 *     icon;
 *   - changing what a form creates says, before it is done, which questions
 *     stay linked: an alert has its own severities and one monitor.
 */

const REFUSED_INCIDENT: PermissionGateResult = {
  isAllowed: false,
  disabledReason: "You need Create Incident to do this.",
};

const REFUSED_ALERT: PermissionGateResult = {
  isAllowed: false,
  disabledReason: "You need Create Alert to do this.",
};

const REFUSED_MAINTENANCE: PermissionGateResult = {
  isAllowed: false,
  disabledReason: "You need Create Scheduled Maintenance to do this.",
};

function gatesFor(gates: {
  incident?: PermissionGateResult;
  alert?: PermissionGateResult;
  maintenance?: PermissionGateResult;
}): jest.Spied<typeof PermissionGate.check> {
  return jest.spyOn(PermissionGate, "check").mockImplementation(((
    model: unknown,
  ): PermissionGateResult => {
    if (model instanceof Incident) {
      return gates.incident || { isAllowed: true };
    }

    if (model instanceof Alert) {
      return gates.alert || { isAllowed: true };
    }

    if (model instanceof ScheduledMaintenance) {
      return gates.maintenance || { isAllowed: true };
    }

    return { isAllowed: true };
  }) as never);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("FORM_TARGET_ICONS", () => {
  test("each target has its product's own icon, and no two share one", () => {
    expect(FORM_TARGET_ICONS).toEqual({
      [FormTargetType.Incident]: IconProp.Alert,
      [FormTargetType.Alert]: IconProp.ExclaimationCircle,
      [FormTargetType.ScheduledMaintenance]: IconProp.Clock,
    });
    expect(new Set(Object.values(FORM_TARGET_ICONS)).size).toBe(
      FORM_TARGET_TYPES.length,
    );
  });
});

describe("getFormTargetSetUpGate", () => {
  test.each([
    [FormTargetType.Incident, Incident, REFUSED_INCIDENT],
    [FormTargetType.Alert, Alert, REFUSED_ALERT],
    [
      FormTargetType.ScheduledMaintenance,
      ScheduledMaintenance,
      REFUSED_MAINTENANCE,
    ],
  ])(
    "%s asks whether the reader may create one",
    (
      target: FormTargetType,
      modelClass: new () => unknown,
      refused: PermissionGateResult,
    ) => {
      const check: jest.Spied<typeof PermissionGate.check> = gatesFor({
        incident: REFUSED_INCIDENT,
        alert: REFUSED_ALERT,
        maintenance: REFUSED_MAINTENANCE,
      });

      expect(getFormTargetSetUpGate(target)).toEqual(refused);
      expect(check).toHaveBeenCalledTimes(1);
      expect(check.mock.calls[0]![0]).toBeInstanceOf(modelClass);
      expect(check.mock.calls[0]![1]).toBe(ModelAction.Create);
    },
  );
});

describe("getFormTargetsToOffer", () => {
  test("offers all three, an alert beside an incident, to someone who may create all three", () => {
    gatesFor({});

    expect(getFormTargetsToOffer()).toEqual([
      FormTargetType.Incident,
      FormTargetType.Alert,
      FormTargetType.ScheduledMaintenance,
    ]);
  });

  test("leaves out each target known to be refused", () => {
    gatesFor({ alert: REFUSED_ALERT });
    expect(getFormTargetsToOffer()).toEqual([
      FormTargetType.Incident,
      FormTargetType.ScheduledMaintenance,
    ]);

    jest.restoreAllMocks();
    gatesFor({ incident: REFUSED_INCIDENT });
    expect(getFormTargetsToOffer()).toEqual([
      FormTargetType.Alert,
      FormTargetType.ScheduledMaintenance,
    ]);

    jest.restoreAllMocks();
    gatesFor({ maintenance: REFUSED_MAINTENANCE });
    expect(getFormTargetsToOffer()).toEqual([
      FormTargetType.Incident,
      FormTargetType.Alert,
    ]);

    jest.restoreAllMocks();
    gatesFor({ incident: REFUSED_INCIDENT, alert: REFUSED_ALERT });
    expect(getFormTargetsToOffer()).toEqual([
      FormTargetType.ScheduledMaintenance,
    ]);
  });

  test("offers none when all three are known to be refused", () => {
    gatesFor({
      incident: REFUSED_INCIDENT,
      alert: REFUSED_ALERT,
      maintenance: REFUSED_MAINTENANCE,
    });

    expect(getFormTargetsToOffer()).toEqual([]);
  });

  test("offers every target while the answer is not known yet, and leaves it to the server", () => {
    // Not loaded yet: neither allowed nor refused with a reason.
    gatesFor({
      incident: { isAllowed: false },
      alert: { isAllowed: false },
      maintenance: { isAllowed: false },
    });

    expect(getFormTargetsToOffer()).toEqual([
      FormTargetType.Incident,
      FormTargetType.Alert,
      FormTargetType.ScheduledMaintenance,
    ]);
  });
});

describe("getDefaultFormTargetToOffer and getCreateFormDisabledReason", () => {
  test("defaults to Incident when offered, otherwise to the first target offered", () => {
    gatesFor({});
    expect(getDefaultFormTargetToOffer()).toBe(FormTargetType.Incident);
    expect(getCreateFormDisabledReason()).toBeUndefined();

    jest.restoreAllMocks();
    gatesFor({ incident: REFUSED_INCIDENT });
    expect(getDefaultFormTargetToOffer()).toBe(FormTargetType.Alert);
    expect(getCreateFormDisabledReason()).toBeUndefined();

    jest.restoreAllMocks();
    gatesFor({ incident: REFUSED_INCIDENT, alert: REFUSED_ALERT });
    expect(getDefaultFormTargetToOffer()).toBe(
      FormTargetType.ScheduledMaintenance,
    );
    expect(getCreateFormDisabledReason()).toBeUndefined();
  });

  test("gives no default and locks Create Form when no target may be set up", () => {
    gatesFor({
      incident: REFUSED_INCIDENT,
      alert: REFUSED_ALERT,
      maintenance: REFUSED_MAINTENANCE,
    });

    expect(getDefaultFormTargetToOffer()).toBeUndefined();
    expect(getCreateFormDisabledReason()).toBe(
      FormsCopy.createFormNoTargetPermission,
    );
  });
});

describe("getChangeTargetDescription: what changing what a form creates keeps", () => {
  test.each([
    [
      FormTargetType.Incident,
      FormTargetType.ScheduledMaintenance,
      FormsCopy.changeTargetToScheduledMaintenance,
    ],
    [
      FormTargetType.ScheduledMaintenance,
      FormTargetType.Incident,
      FormsCopy.changeTargetToIncident,
    ],
    [
      FormTargetType.Incident,
      FormTargetType.Alert,
      FormsCopy.changeTargetToAlert,
    ],
    [
      FormTargetType.ScheduledMaintenance,
      FormTargetType.Alert,
      FormsCopy.changeTargetToAlert,
    ],
    [
      FormTargetType.Alert,
      FormTargetType.Incident,
      FormsCopy.changeTargetFromAlertToIncident,
    ],
    [
      FormTargetType.Alert,
      FormTargetType.ScheduledMaintenance,
      FormsCopy.changeTargetFromAlertToScheduledMaintenance,
    ],
  ])(
    "from %s to %s",
    (from: FormTargetType, to: FormTargetType, words: string) => {
      expect(getChangeTargetDescription({ from, to })).toBe(words);
    },
  );

  test("monitors stay linked only between an incident and a maintenance event", () => {
    expect(FormsCopy.changeTargetToIncident).toContain("monitors");
    expect(FormsCopy.changeTargetToScheduledMaintenance).toContain("monitors");

    for (const words of [
      FormsCopy.changeTargetToAlert,
      FormsCopy.changeTargetFromAlertToIncident,
      FormsCopy.changeTargetFromAlertToScheduledMaintenance,
    ]) {
      expect(words).toContain("Title, description and labels stay linked");
      expect(words).not.toContain("monitors");
    }
  });

  test("says what each submission will create", () => {
    expect(FormsCopy.changeTargetToAlert).toBe(
      "Each submission will create an alert. Title, description and labels stay linked; On Submit settings start over.",
    );
    expect(FormsCopy.changeTargetFromAlertToIncident).toBe(
      "Each submission will declare an incident. Title, description and labels stay linked; On Submit settings start over.",
    );
    expect(FormsCopy.changeTargetFromAlertToScheduledMaintenance).toBe(
      "Each submission will schedule a maintenance event. Title, description and labels stay linked; On Submit settings start over.",
    );
  });
});
