import User from "Common/Models/DatabaseModels/User";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import React, { FunctionComponent, ReactElement, useEffect } from "react";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import ProjectUtil from "Common/UI/Utils/Project";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import UsersElement from "./Users";
import ProjectUser from "../../Utils/ProjectUser";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import Exception from "Common/Types/Exception/Exception";

export interface ComponentProps {
  userIds: Array<ObjectID>;
}

const getUserSortName: (user: User) => string = (user: User): string => {
  return user.name?.toString() || user.email?.toString() || "";
};

const FetchUsers: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [isLoading, setIsLoading] = React.useState<boolean>(true);
  const [error, setError] = React.useState<string>("");
  const [users, setUsers] = React.useState<Array<User>>([]);

  const fetchUsers: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");

    try {
      /*
       * The User model is readable only by that user: listing other users by
       * id is refused for anyone but a master admin ("You do not have
       * permission to access another user's User"). So the people are looked
       * up through their memberships of the project
       * (ProjectUser.readProjectUsersByIds), each once however many teams
       * they are in. Outside a project there is no one to look up.
       */
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      const projectUsers: Array<User> = projectId
        ? await ProjectUser.readProjectUsersByIds({
            projectId: projectId,
            userIds: props.userIds,
          })
        : [];

      setUsers(
        projectUsers.sort((a: User, b: User): number => {
          return getUserSortName(a).localeCompare(getUserSortName(b));
        }),
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchUsers().catch((err: Exception) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (isLoading) {
    return <InlineValueSkeleton />;
  }

  return <UsersElement users={users} />;
};

export default FetchUsers;
