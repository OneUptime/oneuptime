import AdminModelAPI from "../../../Utils/ModelAPI";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import SideMenuComponent from "./SideMenu";
import Route from "Common/Types/API/Route";
import { Green, Yellow } from "Common/Types/BrandColors";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Project from "Common/Models/DatabaseModels/Project";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import {
  drawInviteeEmailField,
  getInviteeEmailError,
} from "Common/UI/Components/InviteeEmailField/InviteeEmailFormField";
import {
  INVITEE_NAME_DESCRIPTION,
  shouldAskForInviteeName,
} from "Common/UI/Utils/InviteeName";
import { InviteSuggestion } from "Common/Types/Team/InviteSuggestions";
import { JSONObject } from "Common/Types/JSON";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import {
  ModalTableBulkDefaultActions,
  ModalType,
} from "Common/UI/Components/ModelTable/BaseModelTable";
import ModelPage from "Common/UI/Components/Page/ModelPage";
import Pill from "Common/UI/Components/Pill/Pill";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import { useServerCanSendEmail } from "Common/UI/Utils/ServerSending";
import { INVITATION_LINK_COPY } from "Common/UI/Components/InvitationLink/InvitationLinkCopy";
import InvitationLinkModal, {
  getInvitationLinkRowAction,
} from "Common/UI/Components/InvitationLink/InvitationLinkModal";
import {
  getAddToTeamDescription,
  useJoinsWithoutInvitation,
} from "Common/UI/Components/InvitationLink/JoinWithoutInvitation";
import {
  MembersNotSignedUp,
  useMembersNotSignedUp,
} from "Common/UI/Components/InvitationLink/MembersNotSignedUp";
import {
  InvitationEmailsNotSent,
  useInvitationEmailsNotSent,
} from "Common/UI/Components/InvitationLink/InvitationEmailsNotSent";
import { getResendInvitationRowAction } from "Common/UI/Components/InvitationLink/ResendInvitation";
import PendingInvitationPill from "../../../Components/User/PendingInvitationPill";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

const ProjectTeamView: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const teamId: ObjectID = Navigation.getLastParamAsObjectID(0);
  const projectId: ObjectID = Navigation.getLastParamAsObjectID(2);

  /*
   * A server that cannot send email sends no invitation (#6825): the form
   * says so, and this master admin is handed the link to send - again,
   * whenever they like, from a pending member's row (#7168).
   */
  const cannotSendEmail: boolean = useServerCanSendEmail() === false;
  // Whether people join at once here, with no invitation to accept (#14611).
  const joinsWithoutInvitation: boolean = useJoinsWithoutInvitation();

  /*
   * A member whose invitation was accepted for them before they had an
   * account still has to sign up (#8191): their row says so, and offers
   * their link.
   */
  const membersNotSignedUp: MembersNotSignedUp =
    useMembersNotSignedUp(cannotSendEmail);
  const [invitationLinkFor, setInvitationLinkFor] = useState<{
    teamMemberId: ObjectID;
    // Their latest invitation email was not sent, on a server that sends email.
    isEmailNotSent: boolean;
    // Sent, and their own mail server refused it (#13093).
    isEmailBounced: boolean;
  } | null>(null);

  /*
   * A pending member whose latest invitation email the mail service refused
   * says Email Not Sent (#9518); their row offers the link, and Resend
   * Invitation (#9519).
   */
  const invitationEmailsNotSent: InvitationEmailsNotSent =
    useInvitationEmailsNotSent(!cannotSendEmail, { isAcrossProjects: true });

  /*
   * The address of the person last picked from the email box's
   * suggestions: someone with an account, so inviting them to this team
   * asks no name for them (Common/UI/Utils/InviteeName).
   */
  const [pickedInviteeEmail, setPickedInviteeEmail] = useState<string>("");

  return (
    <ModelPage<Project>
      modelId={projectId}
      modelNameField="name"
      modelType={Project}
      modelAPI={AdminModelAPI}
      title={t("pages.projectTeamView.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.projects"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.PROJECTS] as Route,
          ),
        },
        {
          title: t("breadcrumbs.project"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.PROJECT_VIEW] as Route,
            { modelId: projectId },
          ),
        },
        {
          title: t("breadcrumbs.projectTeams"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.PROJECT_TEAMS] as Route,
            { modelId: projectId },
          ),
        },
        {
          title: t("breadcrumbs.projectTeam"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.PROJECT_TEAM_VIEW] as Route,
            { modelId: projectId, subModelId: teamId },
          ),
        },
      ]}
      sideMenu={<SideMenuComponent modelId={projectId} />}
    >
      <Fragment>
        <CardModelDetail<Team>
          name="Team Details"
          modelAPI={AdminModelAPI}
          cardProps={{
            title: t("pages.projectTeamView.cardTitle"),
          }}
          isEditable={true}
          editButtonText={t("pages.projectTeamView.editButton")}
          formFields={[
            {
              field: {
                name: true,
              },
              title: "Name",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              placeholder: "Team Name",
              validation: {
                minLength: 2,
              },
              // Not the column's "Any friendly name of this object", written for the API.
              hideColumnDescription: true,
            },
            {
              field: {
                description: true,
              },
              title: "Description",
              fieldType: FormFieldSchemaType.LongText,
              required: false,
              placeholder: "Team Description",
              hideColumnDescription: true,
            },
          ]}
          modelDetailProps={{
            modelType: Team,
            id: "model-detail-team",
            fields: [
              {
                field: {
                  _id: true,
                },
                title: "Team ID",
                fieldType: FieldType.ObjectID,
              },
              {
                field: {
                  name: true,
                },
                title: "Name",
                fieldType: FieldType.Text,
              },
              {
                field: {
                  description: true,
                },
                title: "Description",
                fieldType: FieldType.LongText,
              },
            ],
            modelId: teamId,
          }}
        />

        <ModelTable<TeamMember>
          modelType={TeamMember}
          modelAPI={AdminModelAPI}
          id="project-team-members-table"
          userPreferencesKey="admin-project-team-members-table"
          isDeleteable={true}
          bulkActions={{
            buttons: [ModalTableBulkDefaultActions.Delete],
          }}
          name="Admin > Project > Team > Members"
          createVerb="Invite"
          createdVerb={joinsWithoutInvitation ? "Add" : undefined}
          isCreateable={true}
          isViewable={false}
          // Whose invitation email a pending row asks about, and in which project (#9518).
          selectMoreFields={{
            userId: true,
            projectId: true,
          }}
          actionButtons={[
            getInvitationLinkRowAction<TeamMember>({
              isAvailable: cannotSendEmail,
              isNotSignedUp: membersNotSignedUp.isNotSignedUp,
              isEmailNotSent: (item: TeamMember): boolean => {
                return Boolean(invitationEmailsNotSent.getNotSent(item));
              },
              onOpen: (teamMemberId: ObjectID, item: TeamMember) => {
                setInvitationLinkFor({
                  teamMemberId: teamMemberId,
                  isEmailNotSent:
                    !cannotSendEmail &&
                    Boolean(invitationEmailsNotSent.getNotSent(item)),
                  isEmailBounced:
                    !cannotSendEmail &&
                    invitationEmailsNotSent.getNotSent(item)?.isBounced ===
                      true,
                });
              },
            }),
            getResendInvitationRowAction<TeamMember>({
              isAvailable: !cannotSendEmail,
            }),
          ]}
          onFetchSuccess={(rows: Array<TeamMember>) => {
            membersNotSignedUp.onFetchSuccess(rows);
            invitationEmailsNotSent.onFetchSuccess(rows);
          }}
          query={{
            teamId: teamId,
            projectId: projectId,
          }}
          onBeforeCreate={(item: TeamMember): Promise<TeamMember> => {
            if (!projectId) {
              throw new BadDataException("Project ID cannot be null");
            }
            item.teamId = teamId;
            item.projectId = projectId;
            return Promise.resolve(item);
          }}
          onCreateSuccess={async (
            item: TeamMember,
            modalType?: ModalType,
          ): Promise<TeamMember> => {
            // No email went out: the link to send.
            if (modalType !== ModalType.Edit && cannotSendEmail && item.id) {
              setInvitationLinkFor({
                teamMemberId: item.id,
                isEmailNotSent: false,
                isEmailBounced: false,
              });
            }

            return item;
          }}
          cardProps={{
            title: t("pages.projectTeamView.membersCardTitle"),
            description: t("pages.projectTeamView.membersCardDescription"),
          }}
          noItemsMessage={t("pages.projectTeamView.membersNoItems")}
          formFields={[
            {
              field: {
                user: true,
              },
              title: "Email",
              description: getAddToTeamDescription({
                joinsWithoutInvitation: joinsWithoutInvitation,
                cannotSendEmail: cannotSendEmail,
                isMasterAdmin: true,
                inviteDescription:
                  "Enter the email of the user you would like to invite. We will send them an email letting them know they have been invited to this team.",
              }),
              /*
               * The form's text box, which suggests people as it is typed
               * in, as the Dashboard's team members form does, each with
               * where they stand for this team (#9826,
               * Common/UI/Components/InviteeEmailField): the project's
               * people, and on a server somebody runs its other accounts.
               */
              fieldType: FormFieldSchemaType.CustomComponent,
              required: true,
              placeholder: "member@company.com",
              overrideFieldKey: "email",
              customValidation: getInviteeEmailError,
              getCustomElement: (
                _values: FormValues<TeamMember>,
                customProps: CustomElementProps,
              ): ReactElement => {
                return drawInviteeEmailField({
                  customProps: customProps,
                  projectId: projectId.toString(),
                  teamId: teamId.toString(),
                  onPick: (suggestion: InviteSuggestion) => {
                    setPickedInviteeEmail(suggestion.email);
                  },
                });
              },
            },
            {
              field: {
                user: true,
              },
              /*
               * Asked for every address typed, as the Dashboard's forms ask
               * it (#9745): the server uses it only for an account nobody
               * has signed up to yet. Not for the person picked from the
               * suggestions, who has an account and a name.
               */
              title: "Name",
              description: INVITEE_NAME_DESCRIPTION,
              fieldType: FormFieldSchemaType.Text,
              required: false,
              placeholder: "John Smith",
              overrideFieldKey: "name",
              showIf: (values: FormValues<TeamMember>): boolean => {
                return shouldAskForInviteeName({
                  email: (values as JSONObject)["email"],
                  pickedEmail: pickedInviteeEmail,
                });
              },
            },
            // Nothing to accept where people join at once.
            ...(joinsWithoutInvitation
              ? []
              : [
                  {
                    field: {
                      hasAcceptedInvitation: true,
                    },
                    title: "Accept the invitation automatically",
                    description:
                      "Add this user as a member now, without waiting for them to accept.",
                    fieldType: FormFieldSchemaType.Checkbox,
                    required: false,
                    defaultValue: false,
                  },
                ]),
          ]}
          showRefreshButton={true}
          deleteButtonText="Remove Member"
          filters={[
            {
              field: {
                hasAcceptedInvitation: true,
              },
              type: FieldType.Boolean,
              title: "Accepted Invite",
            },
          ]}
          columns={[
            {
              field: {
                user: {
                  name: true,
                  email: true,
                },
              },
              title: "User",
              type: FieldType.Element,
              getElement: (item: TeamMember): ReactElement => {
                if (!item.user) {
                  return <TableEmptyValue />;
                }
                const name: string =
                  item.user.name?.toString() ||
                  item.user.email?.toString() ||
                  "";
                return (
                  <div>
                    <p className="font-medium">{name || <TableEmptyValue />}</p>
                    {item.user.email ? (
                      <p className="text-xs text-gray-500">
                        {item.user.email.toString()}
                      </p>
                    ) : null}
                  </div>
                );
              },
            },
            {
              field: {
                hasAcceptedInvitation: true,
              },
              title: "Status",
              type: FieldType.Element,
              getElement: (item: TeamMember): ReactElement => {
                if (item.hasAcceptedInvitation) {
                  return (
                    <div className="flex space-x-2">
                      <Pill text="Member" color={Green} />
                      {membersNotSignedUp.isNotSignedUp(item) && (
                        <Pill
                          text={INVITATION_LINK_COPY.notSignedUpPill}
                          color={Yellow}
                        />
                      )}
                    </div>
                  );
                }
                // Invited, Email Not Sent (#9518) or Invitation Sent.
                return (
                  <PendingInvitationPill
                    cannotSendEmail={cannotSendEmail}
                    notSent={invitationEmailsNotSent.getNotSent(item)}
                  />
                );
              },
            },
          ]}
        />

        {invitationLinkFor && (
          <InvitationLinkModal
            teamMemberId={invitationLinkFor.teamMemberId}
            isEmailNotSent={invitationLinkFor.isEmailNotSent}
            isEmailBounced={invitationLinkFor.isEmailBounced}
            onClose={() => {
              setInvitationLinkFor(null);
            }}
          />
        )}

        <ModelDelete
          modelType={Team}
          modelId={teamId}
          modelAPI={AdminModelAPI}
          onDeleteSuccess={() => {
            Navigation.navigate(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.PROJECT_TEAMS] as Route,
                { modelId: projectId },
              ),
            );
          }}
        />
      </Fragment>
    </ModelPage>
  );
};

export default ProjectTeamView;
