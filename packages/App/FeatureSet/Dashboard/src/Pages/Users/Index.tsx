import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../PageComponentProps";
import FieldType from "Common/UI/Components/Types/FieldType";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import UserElement from "../../Components/User/User";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import {
  DeleteConfirmation,
  ModalTableBulkDefaultActions,
} from "Common/UI/Components/ModelTable/BaseModelTable";
import Team from "Common/Models/DatabaseModels/Team";
import TeamsElement from "../../Components/Team/TeamsElement";
import Route from "Common/Types/API/Route";
import { RouteUtil } from "../../Utils/RouteMap";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import Permission from "Common/Types/Permission";
import {
  getProjectChannelState,
  ProjectChannelState,
  ProjectNotificationChannels,
  useProjectNotificationChannels,
} from "../../Components/NotificationMethods/ProjectNotificationChannels";
import { ProjectNotificationChannel } from "../../Components/NotificationMethods/ProjectNotificationChannelsCopy";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import {
  drawInviteeEmailField,
  getBatchInviteeEmailError,
  readFormTeamId,
} from "Common/UI/Components/InviteeEmailField/InviteeEmailFormField";
import {
  extractInviteTeamIds,
  parseInviteEmails,
} from "Common/Utils/BatchInviteEmails";
import Toast from "Common/UI/Utils/Toast";
import {
  INVITEE_NAME_DESCRIPTION,
  shouldAskForInviteeName,
} from "Common/UI/Utils/InviteeName";
import { InviteSuggestion } from "Common/Types/Team/InviteSuggestions";
import { JSONObject } from "Common/Types/JSON";
import Navigation from "Common/UI/Utils/Navigation";
import CreateFormAddress from "Common/UI/Utils/CreateFormAddress";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import Pill from "Common/UI/Components/Pill/Pill";
import { Green, Yellow } from "Common/Types/BrandColors";
import BadDataException from "Common/Types/Exception/BadDataException";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUsersModelAPI from "Common/UI/Utils/ModelAPI/ProjectUsersModelAPI";
import { ProjectUserRow } from "Common/UI/Utils/TeamMembersByUser";
import TeamMembershipRemoval from "../../Utils/TeamMembershipRemoval";
import ProjectSCIM from "Common/Models/DatabaseModels/ProjectSCIM";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Banner from "Common/UI/Components/Banner/Banner";
import useResourceOwners, {
  ResourceFacet,
  buildBooleanFacetQuery,
  buildEntityFacetQuery,
} from "../../Components/ResourceOwners/useResourceOwners";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../../Components/ResourceOwners/FilterChipDropdown";
import {
  loadProjectUserOptions,
  resolveProjectUserOptions,
} from "../../Components/ResourceOwners/ProjectUserFacetOptions";
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import ObjectID from "Common/Types/ObjectID";
import UiAnalytics from "Common/UI/Utils/Analytics";
import {
  RevenueEventName,
  RevenueFunnelStage,
} from "Common/Types/Analytics/RevenueEvent";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import { PluralTemplate } from "Common/Types/Translator";
import {
  InviteTeam,
  canSignedInUserInviteToEveryTeam,
  findDefaultInviteTeam,
} from "../../Utils/DefaultInviteTeam";
import {
  SERVER_EMAIL_COPY,
  ServerEmail,
  canGetInvitationLinks,
  canGetLinksOfInvitationsNotSent,
  canResendInvitations,
  cannotSendEmail,
  useServerEmail,
} from "../../Utils/ServerEmail";
import { canReadInvitationEmailsNotSent } from "../../Utils/InvitationEmailsNotSent";
import InvitationLinkModal, {
  getInvitationLinkRowAction,
} from "Common/UI/Components/InvitationLink/InvitationLinkModal";
import {
  getAddToTeamDescription,
  useJoinsWithoutInvitation,
} from "Common/UI/Components/InvitationLink/JoinWithoutInvitation";
import { getResendInvitationRowAction } from "Common/UI/Components/InvitationLink/ResendInvitation";
import {
  MembersNotSignedUp,
  useMembersNotSignedUp,
} from "Common/UI/Components/InvitationLink/MembersNotSignedUp";
import {
  InvitationEmailsNotSent,
  useInvitationEmailsNotSent,
} from "Common/UI/Components/InvitationLink/InvitationEmailsNotSent";
import PendingInvitationPill from "../../Components/User/PendingInvitationPill";
import {
  ProjectRemovalReach,
  useProjectRemovalReach,
} from "../../Utils/ProjectRemovalReach";
import ProjectRemovalBulkDetails from "../../Components/User/ProjectRemovalBulkDetails";
import {
  MemberSavedSignInSettings,
  getClearMemberSavedSignInSettingsRowAction,
  useMemberSavedSignInSettings,
} from "../../Components/User/MemberSavedSignInSettings";
import MEMBER_SAVED_SIGN_IN_SETTINGS_COPY, {
  MEMBER_SAVED_SIGN_IN_SETTINGS_PILL_TEST_ID,
} from "../../Components/User/MemberSavedSignInSettingsCopy";
import { PillTone } from "Common/UI/Components/Pill/PillTone";

/*
 * What the toasts say of the people Invite User was given: that they were
 * invited, or that they were added, on a server that adds people without an
 * invitation (#14611).
 */
const PERSON_INVITED: string = translationKey("Invited {{email}}");
const PERSON_ADDED: string = translationKey("Added {{email}}");
const PEOPLE_INVITED: PluralTemplate = {
  one: "Invited {{count}} user.",
  other: "Invited {{count}} users.",
};
const PEOPLE_ADDED: PluralTemplate = {
  one: "Added {{count}} user.",
  other: "Added {{count}} users.",
};
const INVITATIONS_NOT_SENT: PluralTemplate = {
  one: "{{count}} invitation could not be sent.",
  other: "{{count}} invitations could not be sent.",
};
const PEOPLE_NOT_ADDED: PluralTemplate = {
  one: "{{count}} user could not be added.",
  other: "{{count}} users could not be added.",
};

const Users: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showInviteUserModal, setShowInviteUserModal] =
    React.useState<boolean>(false);
  const [showScimErrorModal, setShowScimErrorModal] =
    React.useState<boolean>(false);
  const [isPushGroupsManaged, setIsPushGroupsManaged] =
    React.useState<boolean>(false);
  // Whether the SCIM read above has answered, so Invite User knows which to open.
  const [hasCheckedScim, setHasCheckedScim] = React.useState<boolean>(false);

  /*
   * Whether the server can send the invitation email (Utils/ServerEmail):
   * the dialog says so before anyone invites, and a master admin is then
   * handed the link the email would have carried - and can read it again
   * from Get Invitation Link on any pending person's row (#7168), which
   * leaves them on this list (no viewPageRoute).
   */
  const serverEmail: ServerEmail = useServerEmail();
  // Whether people join at once here, with no invitation to accept (#14611).
  const joinsWithoutInvitation: boolean = useJoinsWithoutInvitation();
  const [invitationLinkFor, setInvitationLinkFor] = React.useState<{
    teamMemberId: ObjectID;
    viewPageRoute: Route | null;
    // Their latest invitation email was not sent, on a server that sends email.
    isEmailNotSent: boolean;
    // Sent, and their own mail server refused it (#13093).
    isEmailBounced: boolean;
  } | null>(null);

  /*
   * A member whose invitation was accepted for them before they had an
   * account still has to sign up (#8191): for the master admin who can hand
   * them their link, the row says so, and offers it.
   */
  const membersNotSignedUp: MembersNotSignedUp = useMembersNotSignedUp(
    canGetInvitationLinks(serverEmail),
  );

  /*
   * A pending person whose latest invitation email the mail service
   * refused says Email Not Sent, not Invitation Sent (#9511): asked of the
   * project's Email Logs, for a reader who may read them. A master admin
   * gets their invitation link from the row.
   */
  const invitationEmailsNotSent: InvitationEmailsNotSent =
    useInvitationEmailsNotSent(canReadInvitationEmailsNotSent(serverEmail));

  /*
   * Someone who may remove people only from the teams they own cannot take
   * a person off a team they do not (#6599): the row's Remove from Project
   * says so, and which teams keep them, before it is pressed.
   */
  const removalReach: ProjectRemovalReach = useProjectRemovalReach();

  /*
   * While the project manages its people's sign-in with SSO, its owners see
   * which members still have a password or second step saved that they may
   * clear, and clear one person's from the row (#9993): asked of the server
   * for the members a page shows, under the rule of the Require SSO card's
   * clear of everyone (Components/User/MemberSavedSignInSettings).
   */
  const savedSignInSettings: MemberSavedSignInSettings =
    useMemberSavedSignInSettings();

  /*
   * The team Invite User starts on: the project's members team, when the
   * person inviting may invite to it (Utils/DefaultInviteTeam). Looked up
   * when the dialog is asked for, so the form opens with it picked. Someone
   * who invites only to the teams they own gets none, and picks one of
   * theirs.
   */
  const [defaultInviteTeam, setDefaultInviteTeam] =
    React.useState<InviteTeam | null>(null);
  const [isPreparingInvite, setIsPreparingInvite] =
    React.useState<boolean>(false);

  /*
   * The address of the person last picked from the email box's
   * suggestions: someone with an account the reader may see, so Invite
   * New User asks no name for them (Common/UI/Utils/InviteeName).
   */
  const [pickedInviteeEmail, setPickedInviteeEmail] =
    React.useState<string>("");
  const [tableRefreshToggle, setTableRefreshToggle] =
    React.useState<string>("");

  interface PendingBatchInvite {
    emails: Array<string>;
    teamIds: Array<string>;
    name?: string | undefined;
    phone?: unknown;
  }

  const pendingBatchInviteRef: React.MutableRefObject<PendingBatchInvite | null> =
    React.useRef<PendingBatchInvite | null>(null);

  const openInviteUserModal: () => Promise<void> = async (): Promise<void> => {
    setIsPreparingInvite(true);

    const team: InviteTeam | null = canSignedInUserInviteToEveryTeam()
      ? await findDefaultInviteTeam({
          projectId: ProjectUtil.getCurrentProjectId(),
        })
      : null;

    setDefaultInviteTeam(team);
    // A new invitation: nobody is picked yet.
    setPickedInviteeEmail("");
    setIsPreparingInvite(false);
    setShowInviteUserModal(true);
  };

  const inviteMoreFieldsSection: FormFieldCollapsibleSection<TeamMember> =
    React.useMemo(() => {
      return getAdvancedFormSection<TeamMember>();
    }, []);

  const holdsStageOnCallPhonePermission: boolean = PermissionGate.holdsAnyOf([
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ManageProjectUserNotificationMethod,
  ]);
  const shouldCheckProjectChannels: boolean =
    showInviteUserModal &&
    !isPushGroupsManaged &&
    holdsStageOnCallPhonePermission;

  const projectChannels: ProjectNotificationChannels =
    useProjectNotificationChannels(shouldCheckProjectChannels);

  const canStageOnCallPhoneAtInvite: boolean =
    shouldCheckProjectChannels &&
    (getProjectChannelState(projectChannels, ProjectNotificationChannel.SMS) !==
      ProjectChannelState.Off ||
      getProjectChannelState(
        projectChannels,
        ProjectNotificationChannel.Call,
      ) !== ProjectChannelState.Off);

  // One object per lookup, so re-renders while typing hand the form the same.
  const inviteInitialValues: FormValues<TeamMember> | undefined =
    React.useMemo((): FormValues<TeamMember> | undefined => {
      if (!defaultInviteTeam) {
        return undefined;
      }

      return {
        team: [defaultInviteTeam.id],
      } as unknown as FormValues<TeamMember>;
    }, [defaultInviteTeam]);

  const userExtraFacets: Array<ResourceFacet> = [
    {
      key: "user",
      queryField: "userId",
      label: "User",
      icon: IconProp.User,
      isMultiSelect: true,
      searchPlaceholder: "Search users...",
      loadOptions: loadProjectUserOptions,
      resolveOptions: resolveProjectUserOptions,
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEntityFacetQuery(values, operator, true);
      },
    },
    {
      key: "hasAcceptedInvitation",
      label: "Status",
      icon: IconProp.CheckCircle,
      isMultiSelect: false,
      options: [
        { value: "true", label: "Member" },
        { value: "false", label: "Invitation Sent" },
      ],
      supportedOperators: ["is", "is_not"],
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildBooleanFacetQuery(values, operator);
      },
    },
    {
      key: "team",
      queryField: "teamId",
      label: "Team",
      icon: IconProp.Team,
      isMultiSelect: true,
      searchPlaceholder: "Search teams...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<Team> = {
          projectId: projectId,
        } as Query<Team>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<Team> = await ModelAPI.getList<Team>({
          modelType: Team,
          query: query,
          limit: 50,
          skip: 0,
          select: { _id: true, name: true },
          sort: { name: SortOrder.Ascending },
        });
        return result.data.map((t: Team) => {
          return {
            value: t.id?.toString() || "",
            label: t.name?.toString() || "",
          };
        });
      },
      resolveOptions: async (
        projectId: ObjectID,
        values: Array<string>,
      ): Promise<Array<FilterChipDropdownOption>> => {
        if (values.length === 0) {
          return [];
        }
        const result: ListResult<Team> = await ModelAPI.getList<Team>({
          modelType: Team,
          query: {
            projectId: projectId,
            _id: new Includes(values),
          } as Query<Team>,
          limit: values.length,
          skip: 0,
          select: { _id: true, name: true },
          sort: {},
        });
        return result.data.map((t: Team) => {
          return {
            value: t.id?.toString() || "",
            label: t.name?.toString() || "",
          };
        });
      },
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEntityFacetQuery(values, operator, true);
      },
    },
  ];

  const {
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<TeamMember>({
    persistKey: "settings-users-table",
    showOwnerFacet: false,
    extraFacets: userExtraFacets,
  });

  React.useEffect(() => {
    const checkScim: () => Promise<void> = async () => {
      if (!props.currentProject || !props.currentProject._id) {
        setHasCheckedScim(true);
        return;
      }
      try {
        const scimCount: number = await ModelAPI.count<ProjectSCIM>({
          modelType: ProjectSCIM,
          query: {
            projectId: props.currentProject._id,
            enablePushGroups: true,
          },
        });
        setIsPushGroupsManaged(scimCount > 0);
      } catch {
        // ignore
      } finally {
        setHasCheckedScim(true);
      }
    };
    checkScim();
  }, [props.currentProject]);

  /*
   * Search's Invite User opens this page with ?create=1 (#7035): the invite
   * opens as Invite User opens it - or, while SCIM manages who is in the
   * project, the note that says so - for whoever may invite. Someone who
   * may not sees the list, as anyone does. Reloading opens it again, and
   * closing it takes the ask off the address (CreateFormAddress).
   */
  const isInviteAskedForByAddress: boolean = CreateFormAddress.isAskedFor();
  const mayInvite: boolean = PermissionGate.check(
    new TeamMember(),
    ModelAction.Create,
  ).isAllowed;

  React.useEffect(() => {
    if (!isInviteAskedForByAddress || !mayInvite || !hasCheckedScim) {
      return;
    }

    if (isPushGroupsManaged) {
      setShowScimErrorModal(true);
      return;
    }

    void openInviteUserModal();
  }, [isInviteAskedForByAddress, mayInvite, hasCheckedScim]);

  return (
    <Fragment>
      {isPushGroupsManaged && (
        <Banner
          title="Users are managed by SCIM Push Groups"
          description="Invite or remove users from your identity provider or disable Push Groups in Project Settings > Security > SCIM to manage them here."
        />
      )}

      <ModelTable<TeamMember>
        modelType={TeamMember}
        refreshToggle={tableRefreshToggle}
        /*
         * One row per user, not per team membership. TeamMember is a
         * (user, team) pair, so the default API would list someone who belongs
         * to three teams as three rows - three lines with the same name and
         * avatar, which reads as three different people. This one pages over
         * users and hands each row every team that user belongs to.
         */
        modelAPI={ProjectUsersModelAPI}
        // Nobody created such a row: it is drawn from all of a person's memberships.
        disableRecordCreator={true}
        singularName="User"
        pluralName="Users"
        id="teams-table"
        name="Settings > Users"
        userPreferencesKey="users-table"
        saveFilterProps={{
          tableId: "settings-users-table",
        }}
        isDeleteable={!isPushGroupsManaged}
        /*
         * A row is a person, so removing one removes them from the project -
         * every team they are on. Removing someone from a single team is done
         * from that user's own Teams tab.
         */
        deleteButtonText="Remove from Project"
        bulkActions={
          !isPushGroupsManaged
            ? {
                buttons: [ModalTableBulkDefaultActions.Delete],
                deleteConfirmationWarning:
                  "Each selected user will be removed from every team in this project and lose access to it immediately.",
                /*
                 * Who stays, said before it runs. Once it has, they are
                 * listed among those not removed, with why: the row lock
                 * below keeps them from being sent at all.
                 */
                deleteConfirmationDetails: (
                  items: Array<TeamMember>,
                ): ReactElement => {
                  return (
                    <ProjectRemovalBulkDetails
                      items={items}
                      getPersonKept={removalReach.getPersonKept}
                    />
                  );
                },
              }
            : undefined
        }
        /*
         * Remove from Project stays in the row's menu, locked, for someone
         * the reader's role would leave on some of their teams (#6599).
         */
        getDeleteDisabledReason={removalReach.getDeleteDisabledReason}
        isEditable={false}
        isCreateable={false}
        isViewable={true}
        /*
         * A pending person's row: their invitation link, for a master admin
         * on a server that cannot send email - or whose latest invitation
         * email was not sent (#9511) - and Resend Invitation, for whoever
         * may invite people (#9519). The row stands for every team the
         * person is invited to, and its id is one of those invitations; the
         * link and the email are the person's, whichever one they are read
         * from.
         */
        actionButtons={[
          getInvitationLinkRowAction<TeamMember>({
            isAvailable: canGetInvitationLinks(serverEmail),
            isNotSignedUp: membersNotSignedUp.isNotSignedUp,
            isEmailNotSent: canGetLinksOfInvitationsNotSent(serverEmail)
              ? (item: TeamMember): boolean => {
                  return Boolean(invitationEmailsNotSent.getNotSent(item));
                }
              : undefined,
            onOpen: (teamMemberId: ObjectID, item: TeamMember) => {
              setInvitationLinkFor({
                teamMemberId: teamMemberId,
                viewPageRoute: null,
                isEmailNotSent:
                  !cannotSendEmail(serverEmail) &&
                  Boolean(invitationEmailsNotSent.getNotSent(item)),
                isEmailBounced:
                  !cannotSendEmail(serverEmail) &&
                  invitationEmailsNotSent.getNotSent(item)?.isBounced === true,
              });
            },
          }),
          getResendInvitationRowAction<TeamMember>({
            isAvailable: canResendInvitations(serverEmail),
            getRequestHeaders: () => {
              return ModelAPI.getCommonHeaders();
            },
          }),
          getClearMemberSavedSignInSettingsRowAction({
            savedSignInSettings: savedSignInSettings,
          }),
        ]}
        onFetchSuccess={(rows: Array<TeamMember>) => {
          membersNotSignedUp.onFetchSuccess(rows);
          removalReach.onFetchSuccess(rows);
          invitationEmailsNotSent.onFetchSuccess(rows);
          savedSignInSettings.onFetchSuccess(rows);
        }}
        topContent={filterBar}
        emptyState={facetEmptyState}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        onBeforeDelete={async (item: TeamMember): Promise<TeamMember> => {
          if (isPushGroupsManaged) {
            throw new BadDataException(
              "Cannot remove team members while SCIM Push Groups is enabled for this project. Disable Push Groups to manage members from OneUptime.",
            );
          }
          return item;
        }}
        /*
         * The row already carries every team the person is on (see
         * ProjectUsersModelAPI), so the dialog can name them without a fetch.
         */
        getDeleteConfirmation={async (
          item: TeamMember,
        ): Promise<DeleteConfirmation> => {
          const row: ProjectUserRow = item as ProjectUserRow;

          return TeamMembershipRemoval.buildProjectRemovalConfirmation({
            user: row.user,
            teamNames: (row.teamsForUser || []).map((team: Team) => {
              return team.name?.toString() || "";
            }),
            hasJoined: Boolean(row.hasAcceptedInvitation),
          });
        }}
        cardProps={{
          title: "Users",
          description:
            "Everyone who can sign in to this project, and the teams they belong to. Invite someone to give them access; their teams decide what they can do.",
          buttons: [
            {
              title: "Invite User",
              phoneTitle: "Invite",
              buttonStyle: ButtonStyleType.NORMAL,
              icon: IconProp.Add,
              isLoading: isPreparingInvite,
              onClick: () => {
                if (isPreparingInvite) {
                  return;
                }

                if (isPushGroupsManaged) {
                  setShowScimErrorModal(true);
                } else {
                  void openInviteUserModal();
                }
              },
            },
          ],
        }}
        /*
         * No noItemsMessage: the table's own "No users yet.", then the card's
         * description and Invite User. It said "Please wait, we are
         * refreshing the list of users for this project. Please try again in
         * sometime." - which nothing was doing - under the one list a project
         * is never without, since its owners are on it.
         */
        query={mergeFiltersIntoQuery({
          projectId: ProjectUtil.getCurrentProjectId()!,
        } as Query<TeamMember>)}
        showRefreshButton={true}
        onViewPage={(item: TeamMember) => {
          const viewPageRoute: string =
            RouteUtil.populateRouteParams(props.pageRoute).toString() +
            "/" +
            item.user?.id?.toString();
          return Promise.resolve(new Route(viewPageRoute));
        }}
        filters={[]}
        columns={[
          {
            field: {
              user: {
                name: true,
                email: true,
                profilePictureId: true,
              },
            },
            title: "User",
            type: FieldType.Element,
            getElement: (item: TeamMember) => {
              if (!item.user) {
                return <p>{translator.translateText("User not found")}</p>;
              }
              return <UserElement user={item.user!} />;
            },
          },
          {
            field: {
              team: {
                name: true,
                _id: true,
              },
            },
            title: "Teams",
            type: FieldType.Element,
            getElement: (item: TeamMember) => {
              const teams: Array<Team> = (item as ProjectUserRow).teamsForUser;

              if (!teams || teams.length === 0) {
                return <p>{translator.translateText("No team assigned")}</p>;
              }

              return <TeamsElement teams={teams} />;
            },
            /*
             * Without this the CSV exporter falls back to the column's `field`
             * and writes `item.team` - the one membership the row was built
             * from - so the export would disagree with the cell next to it.
             */
            getExportValue: (item: TeamMember): string => {
              return ((item as ProjectUserRow).teamsForUser || [])
                .map((team: Team) => {
                  return team.name?.toString() || "";
                })
                .filter((name: string) => {
                  return Boolean(name);
                })
                .join("; ");
            },
          },
          {
            field: {
              hasAcceptedInvitation: true,
            },
            title: "Status",
            type: FieldType.Element,
            /*
             * A grouped row's status is derived ("accepted at least one"), so
             * the server cannot order by it: it would sort the memberships,
             * and a user with one accepted and one pending membership would
             * land in the pending block while rendering as a Member. Better no
             * sort control than one that visibly does not sort.
             */
            disableSort: true,
            getElement: (item: TeamMember) => {
              /*
               * Invited, on a server that cannot send email; Email Not Sent,
               * when the latest invitation email was refused (#9511);
               * Invitation Sent otherwise.
               */
              if (!item.hasAcceptedInvitation) {
                return (
                  <PendingInvitationPill
                    serverEmail={serverEmail}
                    notSent={invitationEmailsNotSent.getNotSent(item)}
                  />
                );
              }

              /*
               * Accepted on at least one team makes them a member of the
               * project. Any team they have not accepted yet is called out
               * next to it, because that state is otherwise invisible now that
               * the row no longer shows one team at a time.
               */
              const pendingTeamCount: number =
                (item as ProjectUserRow).pendingTeamCountForUser || 0;

              return (
                <div className="flex space-x-2">
                  <Pill text="Member" color={Green} />
                  {membersNotSignedUp.isNotSignedUp(item) && (
                    <Pill
                      text={SERVER_EMAIL_COPY.notSignedUpPill}
                      color={Yellow}
                    />
                  )}
                  {pendingTeamCount > 0 && (
                    <Pill
                      text={translator.translatePlural(
                        {
                          one: "{{count}} Invitation Pending",
                          other: "{{count}} Invitations Pending",
                        },
                        pendingTeamCount,
                      )}
                      isUserContent={true}
                      color={Yellow}
                    />
                  )}
                  {/*
                   * A password or second step they saved before the project
                   * managed sign-in with SSO, which this owner may clear
                   * (#9993): its Clear Sign-In Settings is in the row's menu.
                   */}
                  {savedSignInSettings.getSettings(item) && (
                    <Pill
                      text={MEMBER_SAVED_SIGN_IN_SETTINGS_COPY.pill}
                      tooltip={MEMBER_SAVED_SIGN_IN_SETTINGS_COPY.pillTooltip}
                      tone={PillTone.Warning}
                      dataTestId={MEMBER_SAVED_SIGN_IN_SETTINGS_PILL_TEST_ID}
                    />
                  )}
                </div>
              );
            },
          },
        ]}
      />
      {showInviteUserModal && !isPushGroupsManaged && (
        <ModelFormModal<TeamMember>
          modelType={TeamMember}
          name="Invite New User"
          title="Invite New User"
          onClose={() => {
            setShowInviteUserModal(false);
            // Opened by ?create=1: Back to the list never opens it again.
            CreateFormAddress.clear();
          }}
          submitButtonText="Invite"
          initialValues={inviteInitialValues}
          onBeforeCreate={async (
            item: TeamMember,
            miscDataProps: JSONObject,
            formValues: JSONObject,
          ): Promise<TeamMember> => {
            const rawEmail: string =
              typeof formValues["email"] === "string"
                ? formValues["email"]
                : typeof miscDataProps["email"] === "string"
                  ? (miscDataProps["email"] as string)
                  : "";
            const parsed: ReturnType<typeof parseInviteEmails> =
              parseInviteEmails(rawEmail);
            const emails: Array<string> =
              parsed.emails.length > 0 ? parsed.emails : [rawEmail.trim()];

            const teamIds: Array<string> = extractInviteTeamIds(
              formValues["team"] ?? item.team ?? item.teamId,
            );

            miscDataProps["email"] = emails[0]!;

            if (emails.length > 1) {
              delete miscDataProps["name"];
              delete miscDataProps["phone"];
            }

            if (teamIds[0]) {
              const firstTeam: Team = new Team();
              firstTeam._id = teamIds[0];
              item.team = firstTeam;
              item.teamId = new ObjectID(teamIds[0]);
            }

            pendingBatchInviteRef.current = {
              emails: emails,
              teamIds: teamIds,
              name:
                emails.length === 1 && typeof formValues["name"] === "string"
                  ? formValues["name"]
                  : undefined,
              phone: emails.length === 1 ? formValues["phone"] : undefined,
            };

            return item;
          }}
          onSuccess={(teamMember: TeamMember | null) => {
            // Take ?create=1 off the address while staying on the Users list.
            CreateFormAddress.clear();

            const batch: PendingBatchInvite | null =
              pendingBatchInviteRef.current;
            pendingBatchInviteRef.current = null;

            const finalizeInvite: () => Promise<void> =
              async (): Promise<void> => {
                const projectId: ObjectID | null =
                  ProjectUtil.getCurrentProjectId();
                const emails: Array<string> = batch?.emails || [];
                const teamIds: Array<string> = batch?.teamIds || [];
                const succeededEmails: Set<string> = new Set<string>();

                if (emails[0]) {
                  succeededEmails.add(emails[0]);
                }

                let failedCount: number = 0;

                if (projectId && emails.length > 0 && teamIds.length > 0) {
                  for (
                    let emailIndex: number = 0;
                    emailIndex < emails.length;
                    emailIndex++
                  ) {
                    const emailAddress: string = emails[emailIndex]!;

                    for (
                      let teamIndex: number = 0;
                      teamIndex < teamIds.length;
                      teamIndex++
                    ) {
                      // First (email, team) pair was already created by ModelFormModal.
                      if (emailIndex === 0 && teamIndex === 0) {
                        continue;
                      }

                      const targetTeamId: string = teamIds[teamIndex]!;

                      try {
                        const member: TeamMember = new TeamMember();
                        member.projectId = projectId;
                        const targetTeam: Team = new Team();
                        targetTeam._id = targetTeamId;
                        member.team = targetTeam;
                        member.teamId = new ObjectID(targetTeamId);

                        const extraProps: JSONObject = {
                          email: emailAddress,
                        };

                        if (emails.length === 1 && batch?.name) {
                          extraProps["name"] = batch.name;
                        }

                        if (emails.length === 1 && batch?.phone) {
                          extraProps["phone"] = batch.phone as JSONObject;
                        }

                        await ModelAPI.createOrUpdate<TeamMember>({
                          model: member,
                          modelType: TeamMember,
                          formType: FormType.Create,
                          miscDataProps: extraProps,
                        });
                        succeededEmails.add(emailAddress);
                      } catch {
                        failedCount += 1;
                      }
                    }
                  }
                }

                setTableRefreshToggle(String(Date.now()));
                setShowInviteUserModal(false);

                if (!teamMember) {
                  return;
                }

                UiAnalytics.captureRevenueEvent(
                  RevenueEventName.TeammateInvited,
                  {
                    funnel_stage: RevenueFunnelStage.Collaboration,
                    project_id: projectId?.toString() || "",
                  },
                );

                const userId: string =
                  teamMember.user?.id?.toString() ||
                  teamMember.userId?.toString() ||
                  "";
                const viewPageRoute: string =
                  RouteUtil.populateRouteParams(props.pageRoute).toString() +
                  "/" +
                  userId;

                /*
                 * No email went out for a single invite: hand a master admin
                 * the link to share, staying on the Users list once closed.
                 */
                if (
                  cannotSendEmail(serverEmail) &&
                  serverEmail.isMasterAdmin &&
                  teamMember.id &&
                  emails.length <= 1
                ) {
                  setInvitationLinkFor({
                    teamMemberId: teamMember.id,
                    viewPageRoute: null,
                    isEmailNotSent: false,
                    isEmailBounced: false,
                  });
                } else if (emails.length > 1) {
                  Toast.success(
                    translator.translatePlural(
                      joinsWithoutInvitation ? PEOPLE_ADDED : PEOPLE_INVITED,
                      succeededEmails.size || 1,
                    ),
                  );
                } else {
                  const invitedEmail: string = emails[0] || "";
                  Toast.success(
                    invitedEmail
                      ? translator.translateTemplate(
                          joinsWithoutInvitation
                            ? PERSON_ADDED
                            : PERSON_INVITED,
                          {
                            email: invitedEmail,
                          },
                        )
                      : translator.translateText("Invitation sent") ||
                          "Invitation sent",
                    userId
                      ? {
                          action: {
                            title: translator.translateText("View") || "View",
                            onClick: () => {
                              Navigation.navigate(new Route(viewPageRoute));
                            },
                          },
                        }
                      : undefined,
                  );
                }

                if (failedCount > 0) {
                  Toast.error(
                    translator.translatePlural(
                      joinsWithoutInvitation
                        ? PEOPLE_NOT_ADDED
                        : INVITATIONS_NOT_SENT,
                      failedCount,
                    ),
                  );
                }
              };

            void finalizeInvite();
          }}
          formProps={{
            name: "Invite New User",
            modelType: TeamMember,
            id: "invite-user-form",
            fields: [
              {
                field: {
                  user: true,
                },
                title: "Email",
                description: getAddToTeamDescription({
                  joinsWithoutInvitation: joinsWithoutInvitation,
                  cannotSendEmail: cannotSendEmail(serverEmail),
                  isMasterAdmin: serverEmail.isMasterAdmin,
                  inviteDescription:
                    "Enter one or more email addresses separated by commas or newlines. We email them an invitation to the selected team.",
                  joinDescription:
                    "Enter one or more email addresses separated by commas or newlines. They join the selected team at once, and get an email that says so.",
                }),
                /*
                 * The form's text box, which suggests people as it is typed
                 * in, each with where they stand for the team picked below
                 * (#9701, Common/UI/Components/InviteeEmailField).
                 */
                fieldType: FormFieldSchemaType.CustomComponent,
                required: true,
                placeholder: "member@company.com",
                overrideFieldKey: "email",
                customValidation: getBatchInviteeEmailError,
                getCustomElement: (
                  values: FormValues<TeamMember>,
                  customProps: CustomElementProps,
                ): ReactElement => {
                  return drawInviteeEmailField({
                    customProps: customProps,
                    teamId: readFormTeamId((values as JSONObject)["team"]),
                    allowMultiple: true,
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
                 * Asked for every address typed, never only for one with no
                 * account: whether an address has one is nobody's to learn
                 * here (#9745). The server uses it only for an account
                 * nobody has signed up to yet.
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
              {
                field: {
                  team: true,
                },
                title: "Team",
                description: defaultInviteTeam
                  ? translator.translateTemplate(
                      "Their team decides what they can do in this project. {{teamName}} is picked to start with; choose another team to give them different access.",
                      { teamName: defaultInviteTeam.name },
                    )
                  : "Their team decides what they can do in this project.",
                fieldType: FormFieldSchemaType.MultiSelectDropdown,
                required: true,
                dropdownModal: {
                  type: Team,
                  labelField: "name",
                  valueField: "_id",
                },
                placeholder: "Select a team",
              },
              ...(canStageOnCallPhoneAtInvite
                ? [
                    {
                      field: {
                        user: true,
                      },
                      title: "On-Call Phone Number",
                      description:
                        "Stages SMS and Call numbers for new accounts or auto-accepted members. Existing accounts are left untouched until they join.",
                      fieldType: FormFieldSchemaType.Phone,
                      required: false,
                      placeholder: "+14155550100",
                      readsLeftToRight: true,
                      overrideFieldKey: "phone",
                      collapsibleSection: inviteMoreFieldsSection,
                    },
                  ]
                : []),
            ],
            formType: FormType.Create,
          }}
        />
      )}
      {invitationLinkFor && (
        <InvitationLinkModal
          teamMemberId={invitationLinkFor.teamMemberId}
          isEmailNotSent={invitationLinkFor.isEmailNotSent}
          isEmailBounced={invitationLinkFor.isEmailBounced}
          onClose={() => {
            const viewPageRoute: Route | null = invitationLinkFor.viewPageRoute;
            setInvitationLinkFor(null);

            if (viewPageRoute) {
              Navigation.navigate(viewPageRoute);
            }
          }}
        />
      )}
      {showScimErrorModal && (
        <ConfirmModal
          title="Users are managed by SCIM Push Groups"
          description="Your identity provider manages team membership. Turn off Push Groups in Project Settings > Security > SCIM to invite people here."
          onSubmit={() => {
            setShowScimErrorModal(false);
            CreateFormAddress.clear();
          }}
          submitButtonText="Close"
        />
      )}
    </Fragment>
  );
};

export default Users;
