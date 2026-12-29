import ScheduleOverrideScopePicker from "./ScheduleOverrideScopePicker";
import {
  ScheduleOverrideScope,
  findScheduleOverrideScope,
  getScheduleOverrideScopeKey,
  getScheduleOverrideTarget,
} from "./ScheduleOverrideScopes";
import UserOverrideFormModal, {
  UserOverrideEditTarget,
} from "./UserOverrideFormModal";
import { UserOverrideDialogTarget } from "./UserOverrideOverlapCheck";
import ObjectID from "Common/Types/ObjectID";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * ADD USER OVERRIDE, FROM A SCHEDULE (issue #16273): the one dialog for an
 * override (UserOverrideFormModal) with "Applies to" over its four rows, on
 * the schedule as it opens (ScheduleOverrideScopes). It opens from the
 * schedule's Overrides page, from a shift on its Final Schedule calendar and
 * from one on the Schedule Timeline. Changing where it applies keeps what
 * the rows already hold.
 */

export interface ComponentProps {
  onCallDutyPolicyScheduleId: ObjectID;
  // Where the reader may add one, the one it starts on first.
  scopes: Array<ScheduleOverrideScope>;
  // What it starts on instead of now: the window of a shift, or of a Get cover link.
  initialTimes?: { startsAt: Date; endsAt: Date } | undefined;
  // Who "Who is away?" starts as instead of the person signed in.
  initialAwayUserId?: string | undefined;
  // The schedule's zone (UserOverrideFormModal).
  timezone?: string | undefined;
  // Said over "Applies to": which schedule, on a page that shows several.
  context?: ReactElement | undefined;
  onClose: () => void;
  // Saved, and where it applies: the list reads its overrides again.
  onSaved: (scope: ScheduleOverrideScope) => void;
  onEditOverride?: ((target: UserOverrideEditTarget) => void) | undefined;
}

const ScheduleOverrideFormModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  // The scope picked, by its key; none picked, it is the first.
  const [pickedKey, setPickedKey] = useState<string | null>(null);

  const scope: ScheduleOverrideScope | undefined = findScheduleOverrideScope(
    props.scopes,
    pickedKey,
  );

  if (!scope) {
    return <></>;
  }

  const target: UserOverrideDialogTarget = getScheduleOverrideTarget(
    scope,
    props.onCallDutyPolicyScheduleId.toString(),
  );

  return (
    <UserOverrideFormModal
      onCallDutyPolicyId={
        target.onCallDutyPolicyId
          ? new ObjectID(target.onCallDutyPolicyId)
          : undefined
      }
      onCallDutyPolicyScheduleId={
        target.onCallDutyPolicyScheduleId
          ? new ObjectID(target.onCallDutyPolicyScheduleId)
          : undefined
      }
      initialTimes={props.initialTimes}
      initialAwayUserId={props.initialAwayUserId}
      timezone={props.timezone}
      beforeFormElement={
        <>
          {props.context}
          <ScheduleOverrideScopePicker
            scopes={props.scopes}
            selected={scope}
            onChange={(next: ScheduleOverrideScope) => {
              setPickedKey(getScheduleOverrideScopeKey(next));
            }}
          />
        </>
      }
      onClose={props.onClose}
      onSaved={() => {
        props.onSaved(scope);
      }}
      onEditOverride={props.onEditOverride}
    />
  );
};

export default ScheduleOverrideFormModal;
