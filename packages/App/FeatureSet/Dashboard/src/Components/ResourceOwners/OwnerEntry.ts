import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import ObjectID from "Common/Types/ObjectID";
import { PeopleAvatarItem } from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";

export type ResourceOwnerEntry =
  | { kind: "user"; user: User }
  | { kind: "team"; team: Team };

export interface OwnerAvatarItem extends PeopleAvatarItem {
  key: string;
  email?: string | undefined;
}

// An owner as PeopleAvatar draws one, with its name.
export const toOwnerAvatarItem: (
  entry: ResourceOwnerEntry,
  index: number,
) => OwnerAvatarItem = (
  entry: ResourceOwnerEntry,
  index: number,
): OwnerAvatarItem => {
  if (entry.kind === "user") {
    const userId: ObjectID | undefined = entry.user.id ?? undefined;

    return {
      key: `user-${userId?.toString() || entry.user._id?.toString() || index}`,
      kind: PeoplePickerKind.User,
      name:
        entry.user.name?.toString() || entry.user.email?.toString() || "User",
      userId,
      hasProfilePicture: Boolean(entry.user.profilePictureId),
      email: entry.user.email?.toString(),
    };
  }

  return {
    key: `team-${entry.team._id?.toString() || index}`,
    kind: PeoplePickerKind.Team,
    name: entry.team.name?.toString() || "Team",
    hasProfilePicture: false,
  };
};
