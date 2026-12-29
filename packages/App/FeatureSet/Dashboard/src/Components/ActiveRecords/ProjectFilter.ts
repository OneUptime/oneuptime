import Project from "Common/Models/DatabaseModels/Project";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import Filter from "Common/UI/Components/ModelFilter/Filter";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";

// The projects the person belongs to, as the project picker lists them.
const USER_PROJECTS_ROUTE: Route = new Route("/project/list-user-projects");

const fetchProjectOptions: () => Promise<
  Array<DropdownOption>
> = async (): Promise<Array<DropdownOption>> => {
  const projects: ListResult<Project> = await ModelAPI.getList<Project>({
    modelType: Project,
    query: {},
    limit: 100,
    skip: 0,
    select: {
      name: true,
      _id: true,
    },
    sort: {
      name: SortOrder.Ascending,
    },
    requestOptions: {
      isMultiTenantRequest: true,
      overrideRequestUrl: URL.fromString(APP_API_URL.toString()).addRoute(
        USER_PROJECTS_ROUTE,
      ),
    },
  });

  return projects.data.map((project: Project): DropdownOption => {
    return {
      label: project.name || "",
      value: project._id || "",
      // A project's name is its owner's, drawn as written.
      isUserContent: true,
    };
  });
};

/*
 * Project, as a filter of a list that reads every project the person belongs
 * to: Active Incidents, Active Alerts and their episodes.
 */
export const getProjectFilter: <
  TModel extends BaseModel,
>() => Filter<TModel> = <TModel extends BaseModel>(): Filter<TModel> => {
  return {
    field: {
      projectId: true,
    } as Filter<TModel>["field"],
    title: "Project",
    type: FieldType.EntityArray,
    filterEntityType: Project,
    filterDropdownField: {
      label: "name",
      value: "_id",
    },
    fetchFilterDropdownOptions: fetchProjectOptions,
  };
};
