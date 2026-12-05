import { getPageAsObserversField } from "../OnCallPolicy/ExecutePolicy/PageAsObserversField";
import {
  ExecuteOnCallPolicyMenuLock,
  getExecuteOnCallPolicyDescription,
  getExecuteOnCallPolicyMenuLock,
} from "../OnCallPolicy/ExecutePolicy/ExecuteOnCallPolicyWords";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGate } from "Common/UI/Utils/PrivateRecordScope";
import { OnCallPageRecordType } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import { EventStanding } from "../../Utils/EventDuration";
import React, { FunctionComponent, ReactElement } from "react";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import IncidentEpisodeFeed, {
  IncidentEpisodeFeedEventType,
} from "Common/Models/DatabaseModels/IncidentEpisodeFeed";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { FeedItemProps } from "Common/UI/Components/Feed/FeedItem";
import getSavedChatMessageFeedAuthor from "Common/UI/Components/Feed/SavedChatMessageFeedAuthor";
import IconProp from "Common/Types/Icon/IconProp";
import Exception from "Common/Types/Exception/Exception";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import UserNotificationEventType from "Common/Types/UserNotification/UserNotificationEventType";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import useFeedItems, {
  UseFeedItemsResult,
} from "Common/UI/Components/Feed/useFeedItems";
import getFeedChangeMarker from "Common/UI/Components/Feed/FeedChangeMarker";
import Query from "Common/Types/BaseDatabase/Query";
import useFeedOptions, {
  UseFeedOptionsResult,
} from "Common/UI/Components/Feed/useFeedOptions";
import FeedCard from "Common/UI/Components/Feed/FeedCard";
import FeedContent from "Common/UI/Components/Feed/FeedContent";
import FeedActionsMenu from "Common/UI/Components/Feed/FeedActionsMenu";
import {
  getFeedEventTypeQuery,
  getFeedNoItemsMessage,
} from "Common/UI/Components/Feed/FeedOptions";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import {
  getIncidentEpisodeFeedIcon,
  getIncidentEpisodeFeedKind,
} from "../EpisodeView/EpisodeFeedIcons";
import {
  FeedEntryKind,
  getFeedEntryColor,
} from "Common/UI/Components/Feed/FeedEntryKind";
import useFeedNoteActions, {
  FeedNoteActions,
} from "../EventNotes/useFeedNoteActions";
import {
  getIncidentEpisodePrivateNoteKind,
  getIncidentEpisodePublicNoteKind,
} from "../EventNotes/NoteKinds/IncidentEpisodeNoteKinds";

export interface ComponentProps {
  incidentEpisodeId: ObjectID;
  /*
   * Bump to reload the feed in place, e.g. after the episode's state changed
   * on the overview. The loaded items stay on screen while it reloads.
   */
  refreshToken?: number | undefined;
  /*
   * Where "Notify status page subscribers" starts on a new public note.
   * False when the episode was created without notifying subscribers.
   */
  notifyStatusPageSubscribersByDefault?: boolean | undefined;
  /*
   * The episode is private: it takes no public notes, so "Add Public Note"
   * is locked with why (EventNoteKind.isPrivateEvent).
   */
  isPrivate?: boolean | undefined;
  /*
   * Where the episode stands now (EpisodeTiming.standing). Resolved,
   * "Execute On-Call Policy" is locked with why; acknowledged, its form says
   * the policy still pages until one of its people answers
   * (ExecuteOnCallPolicyWords). Unknown, it is offered as before.
   */
  standing?: EventStanding | undefined;
}

/*
 * The event type filter's checklist (the feed's ⋯ menu) hands over plain
 * strings. This reads them from the same per-event-type table the feed items
 * use, so the two always match.
 */
export const getIncidentEpisodeFeedEventIcon: (
  eventType: string,
) => IconProp = (eventType: string): IconProp => {
  return getIncidentEpisodeFeedIcon(eventType as IncidentEpisodeFeedEventType);
};

// What its menu's actions start, asked about with the record's scope.
const PRIVATE_RECORD_PAGE: OnCallDutyPolicyExecutionLog =
  new OnCallDutyPolicyExecutionLog();

const IncidentEpisodeFeedElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const notifySubscribersByDefault: boolean =
    props.notifyStatusPageSubscribersByDefault ?? true;
  const [showOnCallPolicyModal, setShowOnCallPolicyModal] =
    React.useState<boolean>(false);

  /*
   * What the reader holds on the incident episode when it is private
   * (PrivateRecordScope): a page about it is started only through a team of theirs that owns it
   * (#8913), so the menu locks it saying why when none of those may.
   */
  const privateRecordGate: ReturnType<typeof usePrivateRecordGate> =
    usePrivateRecordGate();

  // Execute On-Call Policy, by where the incident episode stands and who may page.
  const executePolicyLock: ExecuteOnCallPolicyMenuLock =
    getExecuteOnCallPolicyMenuLock({
      recordType: OnCallPageRecordType.IncidentEpisode,
      standing: props.standing,
      permissionGate: PermissionGate.check(
        new OnCallDutyPolicyExecutionLog(),
        ModelAction.Create,
        privateRecordGate(PRIVATE_RECORD_PAGE),
      ),
    });

  type GetFeedItemsFromEpisodeFeeds = (
    episodeFeeds: IncidentEpisodeFeed[],
  ) => FeedItemProps[];

  const getFeedItemsFromEpisodeFeeds: GetFeedItemsFromEpisodeFeeds = (
    episodeFeeds: IncidentEpisodeFeed[],
  ): FeedItemProps[] => {
    return episodeFeeds.map((episodeFeed: IncidentEpisodeFeed) => {
      return getFeedItemFromEpisodeFeed(episodeFeed);
    });
  };

  type GetFeedItemFromEpisodeFeed = (
    episodeFeed: IncidentEpisodeFeed,
  ) => FeedItemProps;

  const getFeedItemFromEpisodeFeed: GetFeedItemFromEpisodeFeed = (
    episodeFeed: IncidentEpisodeFeed,
  ): FeedItemProps => {
    const kind: FeedEntryKind = getIncidentEpisodeFeedKind(
      episodeFeed.incidentEpisodeFeedEventType,
    );

    return {
      key: episodeFeed.id!.toString(),
      textInMarkdown: episodeFeed.feedInfoInMarkdown || "",
      moreTextInMarkdown: episodeFeed.moreInformationInMarkdown || "",
      /*
       * A note saved from a chat message is led by the message's author;
       * the row's user only saved it (SavedChatMessageFeedAuthor).
       */
      ...getSavedChatMessageFeedAuthor({
        savedFromChatMessage: episodeFeed.savedFromChatMessage,
        user: episodeFeed.user,
      }),
      itemDateTime: episodeFeed.postedAt || episodeFeed.createdAt!,
      color: getFeedEntryColor({
        kind: kind,
        rowColor: episodeFeed.displayColor,
      }),
      icon: kind.icon,
      burstKind: kind.burst,
      detailsLabel: kind.moreText,
      isNote: kind.isNote,
      eventType: episodeFeed.incidentEpisodeFeedEventType,
    };
  };

  const feedOptions: UseFeedOptionsResult = useFeedOptions({
    eventTypes: Object.values(IncidentEpisodeFeedEventType),
    getEventTypeIcon: getIncidentEpisodeFeedEventIcon,
    storageKey: "incident-episode",
    resetKey: props.incidentEpisodeId.toString(),
  });

  const isLiveFeed: boolean = Boolean(
    props.standing && props.standing !== EventStanding.Resolved,
  );

  // The episode's feed, as the reader filters it.
  const feedQuery: Query<IncidentEpisodeFeed> = {
    incidentEpisodeId: props.incidentEpisodeId!,
    ...getFeedEventTypeQuery<IncidentEpisodeFeed>(
      "incidentEpisodeFeedEventType",
      feedOptions.options,
    ),
  };

  const feed: UseFeedItemsResult = useFeedItems<IncidentEpisodeFeed>({
    resourceKey: props.incidentEpisodeId.toString(),
    viewKey: feedOptions.optionsKey,
    refreshToken: props.refreshToken,
    isLive: isLiveFeed,
    // A live poll reads the feed again only once it has changed (#12431).
    getChangeMarker: (): Promise<string> => {
      return getFeedChangeMarker<IncidentEpisodeFeed>({
        modelType: IncidentEpisodeFeed,
        query: feedQuery,
      });
    },
    getItems: async (
      limit: number,
    ): Promise<ListResult<IncidentEpisodeFeed>> => {
      return await ModelAPI.getList<IncidentEpisodeFeed>({
        modelType: IncidentEpisodeFeed,
        query: feedQuery,
        select: {
          moreInformationInMarkdown: true,
          feedInfoInMarkdown: true,
          displayColor: true,
          createdAt: true,
          user: {
            name: true,
            email: true,
            profilePictureId: true,
          },
          incidentEpisodeFeedEventType: true,
          postedAt: true,
          savedFromChatMessage: true,
        },
        skip: 0,
        sort: {
          postedAt: feedOptions.options.sortOrder,
        },
        limit,
      });
    },
    mapItems: (
      episodeFeeds: Array<IncidentEpisodeFeed>,
    ): Array<FeedItemProps> => {
      return getFeedItemsFromEpisodeFeeds(episodeFeeds);
    },
  });

  /*
   * "Add Public Note" and "Add Private Note": the episode's Notes page
   * composer, in a dialog.
   */
  const noteActions: FeedNoteActions = useFeedNoteActions({
    keyPrefix: "incident-episode",
    publicNoteKind: getIncidentEpisodePublicNoteKind({
      incidentEpisodeId: props.incidentEpisodeId,
      isNotifyingByDefault: notifySubscribersByDefault,
      isPrivate: props.isPrivate,
    }),
    privateNoteKind: getIncidentEpisodePrivateNoteKind({
      incidentEpisodeId: props.incidentEpisodeId,
    }),
    onPosted: () => {
      feed.refresh().catch((err: unknown) => {
        feed.setError(API.getFriendlyMessage(err as Exception));
      });
    },
  });

  return (
    <FeedCard
      title={"Episode Feed"}
      description={
        "Everything that has happened to this episode: status changes, notes, owners and every notification sent."
      }
      feedOptions={feedOptions}
      onRefresh={feed.refresh}
      isLive={isLiveFeed}
      actions={
        <FeedActionsMenu key="incident-episode-feed-actions-menu">
          {[
            <MoreMenuItem
              key="incident-episode-action-execute-policy"
              text="Execute On-Call Policy"
              icon={IconProp.Call}
              isDisabled={executePolicyLock.isDisabled}
              tooltip={executePolicyLock.tooltip}
              onClick={() => {
                setShowOnCallPolicyModal(true);
              }}
            />,
            ...noteActions.menuItems,
          ]}
        </FeedActionsMenu>
      }
    >
      <div>
        <FeedContent
          feed={feed}
          noItemsMessage={getFeedNoItemsMessage({
            options: feedOptions.options,
            noItemsMessage: "Nothing has happened to this episode yet.",
          })}
          sortOrder={feedOptions.options.sortOrder}
        />

        {showOnCallPolicyModal && (
          <ModelFormModal
            modelType={OnCallDutyPolicyExecutionLog}
            modalWidth={ModalWidth.Normal}
            name={"execute-on-call-policy"}
            title={"Execute On-Call Policy"}
            description={getExecuteOnCallPolicyDescription({
              recordType: OnCallPageRecordType.IncidentEpisode,
              standing: props.standing,
            })}
            onClose={() => {
              setShowOnCallPolicyModal(false);
            }}
            submitButtonText="Execute Policy"
            onBeforeCreate={async (model: OnCallDutyPolicyExecutionLog) => {
              model.triggeredByIncidentEpisodeId = props.incidentEpisodeId!;
              model.userNotificationEventType =
                UserNotificationEventType.IncidentEpisodeCreated;
              return model;
            }}
            onSuccess={() => {
              setShowOnCallPolicyModal(false);
              feed.refresh().catch((err: unknown) => {
                feed.setError(API.getFriendlyMessage(err as Exception));
              });
            }}
            formProps={{
              name: "create-on-call-policy-log",
              modelType: OnCallDutyPolicyExecutionLog,
              id: "create-on-call-policy-log",
              fields: [
                {
                  field: {
                    onCallDutyPolicy: true,
                  },
                  title: "Select On-Call Policy",
                  description:
                    "Select the on-call policy to execute for this episode.",
                  fieldType: FormFieldSchemaType.Dropdown,
                  dropdownModal: {
                    type: OnCallDutyPolicy,
                    labelField: "name",
                    valueField: "_id",
                    /*
                     * Archived policies page no one, so they are not
                     * offered (OnCallDutyPolicyArchive), as Slack and
                     * Microsoft Teams leave them out of their own form.
                     */
                    query: { isArchived: false },
                  },
                  required: true,
                  placeholder: "Select On-Call Policy",
                },
                // Kept informed rather than asked to respond (OnCallObserverPage).
                getPageAsObserversField(),
              ],
              formType: FormType.Create,
            }}
          />
        )}

        {noteActions.dialog}
      </div>
    </FeedCard>
  );
};

export default IncidentEpisodeFeedElement;
