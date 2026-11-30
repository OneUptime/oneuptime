import FormsCopy from "../FormsCopy";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import FormTargetType, {
  DEFAULT_FORM_TARGET_TYPE,
  FORM_TARGET_TYPES,
} from "Common/Types/Form/FormTargetType";
import IconProp from "Common/Types/Icon/IconProp";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";

/*
 * What a form can create, as the dashboard offers the choice: the Forms
 * list's Create Form and the On Submit page's "What Each Submission
 * Creates" (FormTargetCard). React-free, so the tests read the same rules.
 */

// Each target's icon: the icon its product's own pages use.
export const FORM_TARGET_ICONS: Record<FormTargetType, IconProp> = {
  [FormTargetType.Incident]: IconProp.Alert,
  [FormTargetType.Alert]: IconProp.ExclaimationCircle,
  [FormTargetType.ScheduledMaintenance]: IconProp.Clock,
};

/*
 * Whether the reader may set a form up to create this target, besides the
 * Form permissions: every target takes permission to create that kind of
 * record (#10760, #10943), as the server asks
 * (FormService.assertMaySetUpTarget). Follows PermissionGate's three
 * answers: allowed; refused, with why; not known yet (the permission
 * snapshot has not loaded).
 */
export const getFormTargetSetUpGate: (
  target: FormTargetType,
) => PermissionGateResult = (target: FormTargetType): PermissionGateResult => {
  switch (target) {
    case FormTargetType.Incident:
      return PermissionGate.check(new Incident(), ModelAction.Create);
    case FormTargetType.Alert:
      return PermissionGate.check(new Alert(), ModelAction.Create);
    case FormTargetType.ScheduledMaintenance:
      return PermissionGate.check(
        new ScheduledMaintenance(),
        ModelAction.Create,
      );
  }
};

/*
 * The targets Create Form offers: every one the reader may set a form up
 * for. One the reader is known to be refused is left out - its card would
 * only be refused on save; one not known yet is offered, and the server
 * decides.
 */
export const getFormTargetsToOffer: () => Array<FormTargetType> =
  (): Array<FormTargetType> => {
    return FORM_TARGET_TYPES.filter((target: FormTargetType): boolean => {
      const gate: PermissionGateResult = getFormTargetSetUpGate(target);

      return gate.isAllowed || !gate.disabledReason;
    });
  };

/*
 * The target Create Form starts on: the default when the reader may set
 * one up for it, else the first target offered. Undefined when every target
 * is known to be refused.
 */
export const getDefaultFormTargetToOffer: (
  offered?: Array<FormTargetType>,
) => FormTargetType | undefined = (
  offered: Array<FormTargetType> = getFormTargetsToOffer(),
): FormTargetType | undefined => {
  if (offered.includes(DEFAULT_FORM_TARGET_TYPE)) {
    return DEFAULT_FORM_TARGET_TYPE;
  }

  return offered[0];
};

/*
 * Why Create Form is locked when the reader has Create Form but is known
 * to be refused for every target (none is offered), in English for the
 * shared table to translate; undefined when at least one target is offered.
 */
export const getCreateFormDisabledReason: (
  offered?: Array<FormTargetType>,
) => string | undefined = (
  offered: Array<FormTargetType> = getFormTargetsToOffer(),
): string | undefined => {
  return offered.length === 0
    ? FormsCopy.createFormNoTargetPermission
    : undefined;
};

/*
 * What changing what a form creates keeps, said before it is done: the
 * questions linked to fields both targets have stay linked
 * (convertFormFieldsForTarget) - between an incident and a maintenance
 * event, title, description, monitors and labels; to or from an alert,
 * which has its own severities and one monitor, title, description and
 * labels - and the On Submit settings start over.
 */
export const getChangeTargetDescription: (data: {
  from: FormTargetType;
  to: FormTargetType;
}) => string = (data: { from: FormTargetType; to: FormTargetType }): string => {
  const isFromAlert: boolean = data.from === FormTargetType.Alert;

  switch (data.to) {
    case FormTargetType.Alert:
      return FormsCopy.changeTargetToAlert;
    case FormTargetType.ScheduledMaintenance:
      return isFromAlert
        ? FormsCopy.changeTargetFromAlertToScheduledMaintenance
        : FormsCopy.changeTargetToScheduledMaintenance;
    case FormTargetType.Incident:
    default:
      return isFromAlert
        ? FormsCopy.changeTargetFromAlertToIncident
        : FormsCopy.changeTargetToIncident;
  }
};
