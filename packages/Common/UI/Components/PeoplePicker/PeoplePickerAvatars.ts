import IconProp from "../../../Types/Icon/IconProp";
import { PeoplePickerKind } from "./PeoplePickerTypes";

/*
 * How a pick of each kind is drawn (PeopleAvatar).
 *
 * Apart from what else the picker knows of a kind (PeoplePickerKinds), which
 * brings the models it searches - teams, on-call schedules and policies:
 * every list draws whoever created its records, and would load them all to
 * draw a person.
 */
export type PeoplePickerAvatarStyle =
  // A profile picture, or the person's initials on a colour of their own.
  | { type: "person" }
  // The group's initials on a dark tile, with a small people badge.
  | { type: "group" }
  // Something that is not a person or a group of people.
  | { type: "icon"; icon: IconProp };

export const PEOPLE_PICKER_AVATARS: Record<
  PeoplePickerKind,
  PeoplePickerAvatarStyle
> = {
  [PeoplePickerKind.User]: { type: "person" },
  [PeoplePickerKind.Team]: { type: "group" },
  [PeoplePickerKind.OnCallSchedule]: { type: "icon", icon: IconProp.Calendar },
  // Fast-forward: the one after.
  [PeoplePickerKind.OnCallScheduleNextInRotation]: {
    type: "icon",
    icon: IconProp.Forward,
  },
  [PeoplePickerKind.OnCallPolicy]: { type: "icon", icon: IconProp.Call },
};
