import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGate } from "Common/UI/Utils/PrivateRecordScope";
import ProjectUtil from "Common/UI/Utils/Project";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import { getDialogWhatFailed } from "Common/UI/Utils/DialogWhatFailed";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import AttachmentList from "../../../Components/Attachment/AttachmentList";
import { getModelIdString } from "../../../Utils/ModelId";
import SubscriberNotificationStatus, {
  ResendNotificationOptions,
} from "../../../Components/StatusPageSubscribers/SubscriberNotificationStatus";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import SubscriberNotificationResend from "Common/Types/StatusPage/SubscriberNotificationResend";
import IncidentPostmortemPublication from "Common/Types/StatusPage/IncidentPostmortemPublication";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  INCIDENT_POSTMORTEM_FORM_FIELDS,
  INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS,
} from "../../../Components/Postmortem/IncidentPostmortemForm";
import usePostmortemTemplates, {
  PostmortemTemplatesState,
} from "../../../Components/Postmortem/usePostmortemTemplates";
import PostmortemSummary from "../../../Components/Postmortem/PostmortemSummary";
import {
  PostmortemAddOwners,
  useIncidentOwners,
} from "../../../Components/Postmortem/PostmortemOwners";
import {
  canAddOwners,
  OwnersTarget,
} from "../../../Components/Owners/AddOwners";
import usePostmortemStatuses, {
  PostmortemStatusesState,
} from "../../../Components/Postmortem/usePostmortemStatuses";
import PostmortemActionItems from "../../../Components/Postmortem/ActionItems/PostmortemActionItems";
import PostmortemWorkspace from "../../../Components/Postmortem/Document/PostmortemWorkspace";
import usePostmortemIncidentFacts, {
  PostmortemIncidentFacts,
} from "../../../Components/Postmortem/Document/usePostmortemIncidentFacts";

export const PUBLISHING_TITLE: string = translationKey("Publishing");
export const PUBLISHING_DESCRIPTION: string = translationKey(
  "Show the postmortem on your status page, with the files that support it.",
);
export const EDIT_PUBLISHING: string = translationKey("Edit Publishing");

// Whether the postmortem is on the status page, and so what it says there.
const isPublished: (item: Incident) => boolean = (item: Incident): boolean => {
  return Boolean(item.showPostmortemOnStatusPage);
};

/*
 * An incident's postmortem, written together (#12070).
 *
 * - The postmortem itself (PostmortemWorkspace): where it stands and who
 *   owns it, the facts it is written from, and the document everyone with
 *   the page open writes at once, with its comments, @mentions, version
 *   history, templates, AI draft and the incident's timeline. Its status -
 *   Not Started, Draft, Completed or one of the project's own - moves by
 *   itself as it is written and published (Common/Utils/Incident/
 *   PostmortemStatus); its owners are the incident's owners.
 * - Its publishing: its attachments, and whether the status page shows it -
 *   and, only while it does, whether and when subscribers heard of it and
 *   the time it shows.
 * - Its Action Items (#6801): what the team will do, tracked, and the items
 *   the postmortem lists that are not tracked yet, to track at once - read
 *   off the postmortem as it is written.
 */
const IncidentPostmortem: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  /*
   * What the reader holds on the incident when it is private: writing its
   * postmortem, moving its status and adding owners are offered only when a
   * team of theirs that owns it may (PrivateRecordScope).
   */
  const privateRecordGate: (
    model: BaseModel,
  ) => PermissionGateOptions | undefined = usePrivateRecordGate();

  const postmortemTemplates: PostmortemTemplatesState =
    usePostmortemTemplates();
  const postmortemStatuses: PostmortemStatusesState = usePostmortemStatuses();
  const [error, setError] = useState<string>("");
  /*
   * What failed, in the reader's words, said first in the Error dialog when
   * nobody explained the failure: its title, "Error", names nothing (#7680).
   */
  const [errorWhatFailed, setErrorWhatFailed] = useState<string>("");
  const [refreshToggle, setRefreshToggle] = useState<boolean>(false);
  /*
   * The postmortem as Markdown as it is written, for the action items under
   * it: the ones it lists that are not tracked yet are offered to track.
   * Null until the live postmortem has loaded: what was last saved is read.
   */
  const [liveNote, setLiveNote] = useState<string | null>(null);

  // Bumped once an owner was added from the postmortem's own Add owners.
  const [ownersChangeCount, setOwnersChangeCount] = useState<number>(0);

  const facts: PostmortemIncidentFacts = usePostmortemIncidentFacts({
    projectId: projectId,
    incidentId: modelId,
    refreshToken: String(refreshToggle),
  });

  /*
   * The incident's owners own its postmortem; re-read after every save, and
   * once one was added here.
   */
  const incidentOwners: ReturnType<typeof useIncidentOwners> =
    useIncidentOwners({
      incidentId: modelId,
      refreshToken: `${refreshToggle}-${ownersChangeCount}`,
    });

  const ownersTarget: OwnersTarget = useMemo((): OwnersTarget => {
    return {
      ownerUserModelType: IncidentOwnerUser,
      ownerTeamModelType: IncidentOwnerTeam,
      resourceIdField: "incidentId",
      resourceId: modelId,
    };
  }, [modelId.toString()]);

  const incidentModel: Incident = useMemo((): Incident => {
    return new Incident();
  }, []);

  /*
   * Writing it takes the update of the incident and its postmortem's fields
   * (PermissionGate.checkFormUpdate), as the server's own check does when
   * the page joins the live postmortem. Moving its status takes the update
   * of the incident.
   */
  const writeGate: PermissionGateResult = PermissionGate.checkFormUpdate(
    incidentModel,
    INCIDENT_POSTMORTEM_FORM_FIELDS,
    privateRecordGate(incidentModel),
  );
  const statusGate: PermissionGateResult = PermissionGate.check(
    incidentModel,
    ModelAction.Update,
    privateRecordGate(incidentModel),
  );
  // Adding a person or a team as an owner, as the Owners page does.
  const addOwners: PostmortemAddOwners | undefined = canAddOwners(
    ownersTarget,
    privateRecordGate(new IncidentOwnerUser()),
  )
    ? {
        target: ownersTarget,
        onOwnersChanged: (): void => {
          setOwnersChangeCount((count: number): number => {
            return count + 1;
          });
        },
      }
    : undefined;

  const refresh: () => void = (): void => {
    setRefreshToggle((previous: boolean) => {
      return !previous;
    });
  };

  const handleResendPostmortemNotification: (
    options: ResendNotificationOptions,
  ) => Promise<void> = async (
    options: ResendNotificationOptions,
  ): Promise<void> => {
    try {
      // Reset the notification status to Pending so the worker can pick it up again
      await ModelAPI.updateById({
        id: modelId,
        modelType: Incident,
        data: {
          subscriberNotificationStatusOnPostmortemPublished:
            StatusPageSubscriberNotificationStatus.Pending,
          subscriberNotificationStatusMessageOnPostmortemPublished:
            "Notification queued for resending",
        },
        miscDataProps: SubscriberNotificationResend.getMiscDataProps({
          isToAllSubscribers: options.isToAllStatusPages,
        }),
      });

      // Refresh the data to show updated status
      refresh();
    } catch (err) {
      setErrorWhatFailed(
        getDialogWhatFailed(
          translator,
          translator.translateText("Resend notification") ||
            "Resend notification",
        ) || "",
      );
      setError(API.getFriendlyMessage(err));
    }
  };

  return (
    <>
      <PostmortemWorkspace
        incidentId={modelId}
        projectId={projectId}
        facts={facts}
        writeGate={writeGate}
        privateRecordGate={privateRecordGate}
        templates={postmortemTemplates.templates}
        onMarkdownChange={setLiveNote}
        summary={
          <PostmortemSummary
            incidentId={modelId}
            statusId={facts.incident?.postmortemStatusId?.toString() || null}
            choices={postmortemStatuses.choices}
            canChangeStatus={statusGate.isAllowed}
            onStatusChanged={() => {
              refresh();
            }}
            owners={incidentOwners.owners}
            hasLoadedOwners={incidentOwners.hasLoaded}
            addOwners={addOwners}
          />
        }
      />

      <CardModelDetail<Incident>
        name="Postmortem Publishing"
        cardProps={{
          title: PUBLISHING_TITLE,
          description: PUBLISHING_DESCRIPTION,
        }}
        refresher={refreshToggle}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        editButtonText={EDIT_PUBLISHING}
        // The dialog names what it edits, as the button does - not "Edit Incident".
        editModalTitle={EDIT_PUBLISHING}
        onSaveSuccess={() => {
          refresh();
        }}
        formFields={INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: Incident,
          id: "model-detail-incident-postmortem-publishing",
          selectMoreFields: {
            subscriberNotificationStatusMessageOnPostmortemPublished: true,
            // Whether a skipped notification still waits for the incident to show.
            isVisibleOnStatusPage: true,
            isPrivate: true,
          },
          /*
           * The files first, then the status page: whether the postmortem
           * is on it and, only while it is, whether and when subscribers
           * heard about it and the time it shows.
           */
          fields: [
            {
              field: {
                postmortemAttachments: {
                  _id: true,
                  name: true,
                  fileType: true,
                  createdAt: true,
                },
              },
              title: "Postmortem Attachments",
              colSpan: 2,
              fieldType: FieldType.Element,
              getElement: (item: Incident): ReactElement => {
                const modelIdString: string | null = getModelIdString(item);

                if (!item.postmortemAttachments?.length) {
                  return (
                    <div className="text-sm text-gray-500">
                      {translator.translateText(
                        "No postmortem attachments uploaded for this incident.",
                      )}
                    </div>
                  );
                }

                if (!modelIdString) {
                  return (
                    <div className="text-sm text-gray-500 italic">
                      {translator.translateText(
                        "Attachments are available but the incident identifier is missing, so they cannot be displayed.",
                      )}
                    </div>
                  );
                }

                return (
                  <AttachmentList
                    modelId={modelIdString}
                    attachments={item.postmortemAttachments}
                    attachmentApiPath="/incident/postmortem/attachment"
                  />
                );
              },
            },
            {
              field: {
                showPostmortemOnStatusPage: true,
              },
              title: "Postmortem visible on Status Page?",
              fieldType: FieldType.Boolean,
            },
            {
              field: {
                notifySubscribersOnPostmortemPublished: true,
              },
              title: "Notify Subscribers",
              fieldType: FieldType.Boolean,
              showIf: isPublished,
            },
            {
              field: {
                subscriberNotificationStatusOnPostmortemPublished: true,
              },
              title: "Subscriber Notification Status",
              fieldType: FieldType.Element,
              showIf: (item: Incident): boolean => {
                return (
                  isPublished(item) &&
                  Boolean(item.notifySubscribersOnPostmortemPublished)
                );
              },
              getElement: (item: Incident): ReactElement => {
                /*
                 * Published while the incident is hidden: not sent yet,
                 * rather than not to be sent - it goes out when the incident
                 * is made visible on status pages.
                 */
                const isWaitingForIncident: boolean =
                  IncidentPostmortemPublication.isWaitingForIncidentToShow(
                    item,
                  );

                return (
                  <SubscriberNotificationStatus
                    status={
                      item.subscriberNotificationStatusOnPostmortemPublished
                    }
                    subscriberNotificationStatusMessage={
                      item.subscriberNotificationStatusMessageOnPostmortemPublished
                    }
                    statusText={
                      isWaitingForIncident
                        ? IncidentPostmortemPublication.hiddenIncidentLabel
                        : undefined
                    }
                    isWaiting={isWaitingForIncident}
                    onResendNotification={handleResendPostmortemNotification}
                  />
                );
              },
            },
            {
              field: {
                postmortemPostedAt: true,
              },
              title: "Postmortem Published At",
              fieldType: FieldType.DateTime,
              showIf: isPublished,
            },
          ],
          modelId: modelId,
        }}
      />

      {/*
       * What the postmortem says the team will do, tracked: each with its
       * owner and due date, and what it became (#6801).
       */}
      <PostmortemActionItems
        incidentId={modelId}
        postmortemNote={liveNote ?? facts.incident?.postmortemNote ?? ""}
        refreshToken={String(refreshToggle)}
      />

      {error ? (
        <ConfirmModal
          title={`Error`}
          description={`${error}`}
          errorWhatFailed={errorWhatFailed || undefined}
          submitButtonText={"Close"}
          onSubmit={() => {
            setError("");
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default IncidentPostmortem;
