import IncidentEpisodeRoleMember from "Common/Models/DatabaseModels/IncidentEpisodeRoleMember";
import IncidentMember from "Common/Models/DatabaseModels/IncidentMember";
import IncidentRole from "Common/Models/DatabaseModels/IncidentRole";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";

/*
 * Giving one of the project's incident roles to a person, on an incident
 * or an incident episode: one row naming the record, the project, the
 * person and the role. The roles card's own Assign gives a role this way,
 * and so does the overview header's, which gives the commander right where
 * it names them. Handing a role on to someone else changes that row's
 * person (reassignIncidentRole). Each rejects with the server's reason.
 */

export const assignIncidentRole: (data: {
  incidentId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}) => Promise<void> = async (data: {
  incidentId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}): Promise<void> => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    throw new Error("Project ID not found");
  }

  const member: IncidentMember = new IncidentMember();
  member.incidentId = data.incidentId;
  member.projectId = projectId;
  member.userId = data.userId;
  member.incidentRoleId = data.roleId;

  await ModelAPI.create({
    model: member,
    modelType: IncidentMember,
  });
};

/*
 * Handing a role on an incident from the person who holds it to someone
 * else (Reassign): one update of the role's row, which keeps its incident
 * and its role and names the new person - one change, which Edit Incident
 * Member allows (#10191). It was a delete and then a create, so handing a
 * role on asked to take people off roles, and a create refused after the
 * delete left the role with nobody. The roles card's Reassign hands a role
 * on this way, and so does the overview header, where the commander is
 * named. Rejects with the server's reason.
 */
export const reassignIncidentRole: (data: {
  memberId: ObjectID;
  userId: ObjectID;
}) => Promise<void> = async (data: {
  memberId: ObjectID;
  userId: ObjectID;
}): Promise<void> => {
  await ModelAPI.updateById({
    modelType: IncidentMember,
    id: data.memberId,
    data: {
      userId: data.userId,
    },
  });
};

// The same on an incident episode, whose incidents follow it on the server.
export const reassignIncidentEpisodeRole: (data: {
  memberId: ObjectID;
  userId: ObjectID;
}) => Promise<void> = async (data: {
  memberId: ObjectID;
  userId: ObjectID;
}): Promise<void> => {
  await ModelAPI.updateById({
    modelType: IncidentEpisodeRoleMember,
    id: data.memberId,
    data: {
      userId: data.userId,
    },
  });
};

export const assignIncidentEpisodeRole: (data: {
  incidentEpisodeId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}) => Promise<void> = async (data: {
  incidentEpisodeId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}): Promise<void> => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    throw new Error("Project ID not found");
  }

  const member: IncidentEpisodeRoleMember = new IncidentEpisodeRoleMember();
  member.incidentEpisodeId = data.incidentEpisodeId;
  member.projectId = projectId;
  member.userId = data.userId;
  member.incidentRoleId = data.roleId;

  await ModelAPI.create({
    model: member,
    modelType: IncidentEpisodeRoleMember,
  });
};

/*
 * Whether a role takes one person only. Asked of the role itself: the server
 * does not tell these two columns through a row that gives the role.
 */
const isRoleForOnePerson: (roleId: ObjectID) => Promise<boolean> = async (
  roleId: ObjectID,
): Promise<boolean> => {
  const role: IncidentRole | null = await ModelAPI.getItem<IncidentRole>({
    modelType: IncidentRole,
    id: roleId,
    select: {
      isPrimaryRole: true,
      canAssignMultipleUsers: true,
    },
  });

  return Boolean(role && (role.isPrimaryRole || !role.canAssignMultipleUsers));
};

/*
 * Giving a role on a record that was just declared, to whom its form says:
 * the person picked for it, or who declares the record. The on-call
 * policies the record starts page at once, and one of them may have given
 * the role to whoever it paged by then. A role for one person takes no
 * second one, and what the form says goes first: it is handed on from them.
 * Rejects with the server's reason when it can be given neither way.
 */
const giveRoleOnDeclare: (data: {
  userId: ObjectID;
  roleId: ObjectID;
  give: () => Promise<void>;
  readHolders: () => Promise<Array<IncidentMember | IncidentEpisodeRoleMember>>;
  handOn: (memberId: ObjectID) => Promise<void>;
}) => Promise<void> = async (data: {
  userId: ObjectID;
  roleId: ObjectID;
  give: () => Promise<void>;
  readHolders: () => Promise<Array<IncidentMember | IncidentEpisodeRoleMember>>;
  handOn: (memberId: ObjectID) => Promise<void>;
}): Promise<void> => {
  try {
    await data.give();
  } catch (err) {
    const [holder, another]: Array<IncidentMember | IncidentEpisodeRoleMember> =
      await data.readHolders();

    if (!holder?.id || another || !(await isRoleForOnePerson(data.roleId))) {
      throw err;
    }

    if (holder.userId?.toString() !== data.userId.toString()) {
      await data.handOn(holder.id);
    }
  }
};

export const giveIncidentRoleOnDeclare: (data: {
  incidentId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}) => Promise<void> = async (data: {
  incidentId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}): Promise<void> => {
  await giveRoleOnDeclare({
    userId: data.userId,
    roleId: data.roleId,
    give: (): Promise<void> => {
      return assignIncidentRole(data);
    },
    readHolders: async (): Promise<Array<IncidentMember>> => {
      const holders: ListResult<IncidentMember> =
        await ModelAPI.getList<IncidentMember>({
          modelType: IncidentMember,
          query: {
            incidentId: data.incidentId,
            incidentRoleId: data.roleId,
          },
          limit: 2,
          skip: 0,
          select: {
            _id: true,
            userId: true,
          },
          sort: {},
        });
      return holders.data;
    },
    handOn: (memberId: ObjectID): Promise<void> => {
      return reassignIncidentRole({ memberId, userId: data.userId });
    },
  });
};

// The same on an incident episode.
export const giveIncidentEpisodeRoleOnDeclare: (data: {
  incidentEpisodeId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}) => Promise<void> = async (data: {
  incidentEpisodeId: ObjectID;
  userId: ObjectID;
  roleId: ObjectID;
}): Promise<void> => {
  await giveRoleOnDeclare({
    userId: data.userId,
    roleId: data.roleId,
    give: (): Promise<void> => {
      return assignIncidentEpisodeRole(data);
    },
    readHolders: async (): Promise<Array<IncidentEpisodeRoleMember>> => {
      const holders: ListResult<IncidentEpisodeRoleMember> =
        await ModelAPI.getList<IncidentEpisodeRoleMember>({
          modelType: IncidentEpisodeRoleMember,
          query: {
            incidentEpisodeId: data.incidentEpisodeId,
            incidentRoleId: data.roleId,
          },
          limit: 2,
          skip: 0,
          select: {
            _id: true,
            userId: true,
          },
          sort: {},
        });
      return holders.data;
    },
    handOn: (memberId: ObjectID): Promise<void> => {
      return reassignIncidentEpisodeRole({ memberId, userId: data.userId });
    },
  });
};
