import RecordActorType from "../../../Types/Database/RecordActor";
import IconProp from "../../../Types/Icon/IconProp";
import { RecordActivityActor } from "../Detail/DetailRecordActivity";
import PeopleAvatar, {
  AvatarIcon,
  PeopleAvatarSize,
} from "../PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "../PeoplePicker/PeoplePickerTypes";
import React, { FunctionComponent, ReactElement } from "react";

// What stands where a person's picture would for what is not one.
const ACTOR_ICONS: Record<RecordActorType, IconProp> = {
  [RecordActorType.User]: IconProp.User,
  [RecordActorType.MasterAdmin]: IconProp.User,
  [RecordActorType.McpClient]: IconProp.Terminal,
  [RecordActorType.ApiKey]: IconProp.Key,
  [RecordActorType.Workflow]: IconProp.Workflow,
  [RecordActorType.System]: IconProp.Automation,
};

export interface ComponentProps {
  actor: RecordActivityActor;
  // The person's, for their picture.
  userId?: string | undefined;
  hasProfilePicture?: boolean | undefined;
  // In place of its kind's icon, where more is known of what is no person: a probe.
  icon?: IconProp | undefined;
  size: PeopleAvatarSize;
  className?: string | undefined;
}

/*
 * Who or what did something to a record, as a picture beside its name: in a
 * list's cell (RecordActorValue), and under the states of an incident's or an
 * alert's header (the Dashboard's EventStateTrack). A person is their
 * picture, or their initials; what is no person is an icon, and never looks
 * like one. Decoration: the name beside it says who it is.
 */
const RecordActorPicture: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <span
      aria-hidden="true"
      className={`inline-flex flex-shrink-0 ${props.className || ""}`}
    >
      {props.actor.personName ? (
        <PeopleAvatar
          item={{
            kind: PeoplePickerKind.User,
            name: props.actor.personName,
            userId: props.userId,
            hasProfilePicture: props.hasProfilePicture,
          }}
          size={props.size}
        />
      ) : (
        <AvatarIcon
          icon={props.icon || ACTOR_ICONS[props.actor.type]}
          size={props.size}
        />
      )}
    </span>
  );
};

export default RecordActorPicture;
