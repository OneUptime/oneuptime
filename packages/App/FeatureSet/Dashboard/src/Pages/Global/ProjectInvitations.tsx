import EventName from "../../Utils/EventName";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import {
  RowActionConfirmation,
  RowActionContext,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Page from "Common/UI/Components/Page/Page";
import FieldType from "Common/UI/Components/Types/FieldType";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import { leaveTeam } from "Common/UI/Utils/LeaveTeam";
import ModelAPI, { RequestOptions } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import User from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import React, { FunctionComponent, ReactElement } from "react";

const Home: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <Page
      title={"Project Invitations"}
      breadcrumbLinks={[
        {
          title: "Home",
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: "Project Invitations",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.PROJECT_INVITATIONS] as Route,
          ),
        },
      ]}
    >
      <ModelTable<TeamMember>
        modelType={TeamMember}
        name="Project Invitations"
        id="team-member-table"
        userPreferencesKey="project-invitations-table"
        saveFilterProps={{
          tableId: "project-invitations-table",
        }}
        isDeleteable={false}
        query={{
          userId: User.getUserId(),
          hasAcceptedInvitation: false,
        }}
        fetchRequestOptions={
          {
            isMultiTenantRequest: true,
          } as RequestOptions
        }
        isEditable={false}
        showRefreshButton={true}
        isCreateable={false}
        isViewable={false}
        cardProps={{
          title: "Pending Invitations",
          description:
            "When someone invites you to a project or a team, the invitation waits here until you accept or reject it.",
        }}
        noItemsMessage={"No project or team invitations for you so far."}
        singularName="Project Invitation"
        pluralName="Project Invitations"
        actionButtons={[
          {
            title: "Accept",
            buttonStyleType: ButtonStyleType.SUCCESS_OUTLINE,
            icon: IconProp.Check,
            onClick: async (
              item: TeamMember,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                // accept invite.
                await ModelAPI.updateById({
                  modelType: TeamMember,
                  id: new ObjectID(item["_id"] ? item["_id"].toString() : ""),
                  data: {
                    hasAcceptedInvitation: true,
                    invitationAcceptedAt: new Date(),
                  },

                  requestOptions: {
                    isMultiTenantRequest: true,
                  },
                });

                onCompleteAction();
                Navigation.reload();
              } catch (err) {
                GlobalEvents.dispatchEvent(
                  EventName.PROJECT_INVITATIONS_REFRESH,
                );
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
          /*
           * Not the table's own delete: that is held to what the reader may do
           * in the project they have open, which the invitation is not about.
           */
          {
            title: "Reject",
            buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
            icon: IconProp.Close,
            getConfirmation: (item: TeamMember): RowActionConfirmation => {
              return {
                title: "Reject invitation",
                description: translator.translateTemplate(
                  "Reject the invitation to {{project}}? This rejects your invitations to all of its teams, and you need a new one to join.",
                  {
                    project:
                      item.project?.name?.toString() ||
                      item.projectId?.toString() ||
                      "",
                  },
                ),
                submitButtonText: "Reject",
                submitButtonType: ButtonStyleType.DANGER,
              };
            },
            onClick: async (
              item: TeamMember,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
              context?: RowActionContext | undefined,
            ) => {
              try {
                await leaveTeam({
                  teamMemberId: new ObjectID(item._id?.toString() || ""),
                  requestOptions: {
                    isMultiTenantRequest: true,
                  },
                });

                context?.refresh();
                GlobalEvents.dispatchEvent(
                  EventName.PROJECT_INVITATIONS_REFRESH,
                );
                onCompleteAction();
              } catch (err) {
                onError(err as Error);
              }
            },
          },
        ]}
        filters={[
          {
            field: {
              project: {
                name: true,
              },
            },
            type: FieldType.Text,
            title: "Project",
          },
          {
            field: {
              team: {
                name: true,
              },
            },
            type: FieldType.Text,
            title: "Team",
          },
        ]}
        columns={[
          {
            field: {
              project: {
                name: true,
              },
            },
            title: "Project Invited to",
            type: FieldType.Text,
            selectedProperty: "name",
          },
          {
            field: {
              team: {
                name: true,
              },
            },
            title: "Team Invited to",
            type: FieldType.Text,
            selectedProperty: "name",
          },
        ]}
      />
    </Page>
  );
};

export default Home;
