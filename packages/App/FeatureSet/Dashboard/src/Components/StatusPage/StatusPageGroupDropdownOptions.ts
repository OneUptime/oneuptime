import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageGroupTreeUtil from "Common/Utils/StatusPage/GroupTree";

/**
 * A status page's groups, for the group pickers of its monitor rules and
 * monitor group rules. Groups nest, so each option shows the full path -
 * two groups can easily be called "Region 1000" at different levels. Read
 * every time a form opens, so a group added a moment ago can be picked.
 */
export const fetchStatusPageGroupOptions: (
  statusPageId: ObjectID,
) => Promise<Array<DropdownOption>> = async (
  statusPageId: ObjectID,
): Promise<Array<DropdownOption>> => {
  const listResult: ListResult<StatusPageGroup> =
    await ModelAPI.getList<StatusPageGroup>({
      modelType: StatusPageGroup,
      query: {
        statusPageId: statusPageId,
        projectId: ProjectUtil.getCurrentProjectId()!,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        _id: true,
        name: true,
        order: true,
        parentStatusPageGroupId: true,
      },
      sort: {
        order: SortOrder.Ascending,
      },
      requestOptions: {},
    });

  const allGroups: Array<StatusPageGroup> = listResult.data;

  return allGroups.map((group: StatusPageGroup) => {
    const path: Array<string> = StatusPageGroupTreeUtil.getAncestorGroups({
      statusPageGroup: group,
      statusPageGroups: allGroups,
    })
      .reverse()
      .map((ancestor: StatusPageGroup) => {
        return ancestor.name || "";
      });

    return {
      value: group._id?.toString() || "",
      label: [...path, group.name || ""].join(" › "),
      // The groups' names, as the status page names them.
      isUserContent: true,
    };
  });
};

export default fetchStatusPageGroupOptions;
