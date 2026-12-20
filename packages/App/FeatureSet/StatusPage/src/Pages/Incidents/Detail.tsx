import Page from "../../Components/Page/Page";
import API from "../../Utils/API";
import getAffectedResourceLabel from "../../Utils/AffectedResourceLabel";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import PageComponentProps from "../PageComponentProps";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { Gray500, Green, Red } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import EventItem, {
  ComponentProps as EventItemComponentProps,
  TimelineAttachment,
  TimelineItem,
  TimelineItemType,
} from "Common/UI/Components/EventItem/EventItem";
import {
  EventItemRelatedEvent,
  EventItemRelatedEvents,
} from "Common/UI/Components/EventItem/EventItemRelatedEvents";
import { translatePlural } from "Common/UI/Utils/TranslateTemplate";
import {
  getEpisodeIncidents,
  PartOfEpisode,
  readEpisodeIncidents,
  readPartOfEpisodes,
  RELATED_INCIDENTS_WORDS,
} from "../../Utils/IncidentGrouping";
import { StatusPageApiRoute } from "Common/ServiceRoute";
import { EventDetailSkeleton } from "../../Components/Skeleton/PageSkeletons";
import Navigation from "Common/UI/Utils/Navigation";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentFeed from "Common/Models/DatabaseModels/IncidentFeed";
import IncidentPostmortemPublication from "Common/Types/StatusPage/IncidentPostmortemPublication";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import { StateListType } from "Common/Utils/StateOrder";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodePublicNote from "Common/Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentEpisodeStateTimeline from "Common/Models/DatabaseModels/IncidentEpisodeStateTimeline";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import FileModel from "Common/Models/DatabaseModels/File";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import i18n from "../../Utils/i18n";
import { translateStatusName } from "../../Utils/StatusTranslation";
import useAsyncEffect from "use-async-effect";

// Incident Event Item Helper
type GetIncidentEventItemFunctionProps = {
  incident: Incident;
  incidentPublicNotes: Array<IncidentPublicNote>;
  incidentStateTimelines: Array<IncidentStateTimeline>;
  incidentSeverityChanges?: Array<IncidentFeed> | undefined;
  /*
   * The project's incident states: a timeline row in the project's resolved
   * state, or in one placed after it, shows the resolved check
   * (Common/Utils/ResolvedState).
   */
  incidentStates: Array<IncidentState>;
  statusPageResources: Array<StatusPageResource>;
  monitorsInGroup: Dictionary<Array<ObjectID>>;
  isPreviewPage: boolean;
  isSummary: boolean;
  /*
   * On a page that shows episodes too, the episodes the page shows that
   * hold this incident, which its page names ("Part of Infrastructure
   * Outage") as each episode's page lists its incidents (#9181). Grouped by
   * episode, it has no card of its own: this says where it is listed.
   */
  partOfEpisodes?: Array<PartOfEpisode> | undefined;
};

/*
 * The route to an incident's page on this status page - an episode's too:
 * the page opens an episode under the incident's own route (Detail).
 */
const getIncidentRoute: (data: {
  id: ObjectID;
  isPreviewPage: boolean;
}) => Route = (data: { id: ObjectID; isPreviewPage: boolean }): Route => {
  return RouteUtil.populateRouteParams(
    data.isPreviewPage
      ? (RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route)
      : (RouteMap[PageMap.INCIDENT_DETAIL] as Route),
    data.id,
  );
};

/*
 * The incidents an episode lists: each its own row, with its state and when
 * it was declared, opening its own page. Its own page lists them whenever
 * the page shows incidents too (#9181), open; a list's card, folded, only
 * on a page that groups incidents by episode (Pages/Incidents/List,
 * Pages/Overview).
 */
const getRelatedIncidents: (data: {
  incidents: Array<Incident>;
  isPreviewPage: boolean;
  isOpenByDefault: boolean;
}) => EventItemRelatedEvents | undefined = (data: {
  incidents: Array<Incident>;
  isPreviewPage: boolean;
  isOpenByDefault: boolean;
}): EventItemRelatedEvents | undefined => {
  if (data.incidents.length === 0) {
    return undefined;
  }

  return {
    title: translatePlural(RELATED_INCIDENTS_WORDS, data.incidents.length),
    isOpenByDefault: data.isOpenByDefault,
    items: data.incidents.map((incident: Incident): EventItemRelatedEvent => {
      const incidentId: string = (
        incident.id?.toString() ||
        incident._id ||
        ""
      ).toString();
      const declaredAt: Date | undefined =
        incident.declaredAt || (incident.createdAt as Date | undefined);

      return {
        id: incidentId,
        title: incident.title || "",
        detail: declaredAt
          ? i18n.t("incidents.declaredAtTime", {
              time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                declaredAt,
              ),
            })
          : undefined,
        statusName: incident.currentIncidentState?.name
          ? translateStatusName(
              StateListType.IncidentState,
              incident.currentIncidentState.name,
            )
          : undefined,
        statusColor: incident.currentIncidentState?.color || undefined,
        route: incidentId
          ? getIncidentRoute({
              id: new ObjectID(incidentId),
              isPreviewPage: data.isPreviewPage,
            })
          : undefined,
      };
    }),
  };
};

type GetIncidentEventItemFunction = (
  props: GetIncidentEventItemFunctionProps,
) => EventItemComponentProps;

export const getIncidentEventItem: GetIncidentEventItemFunction = (
  props: GetIncidentEventItemFunctionProps,
): EventItemComponentProps => {
  const {
    incident,
    incidentPublicNotes,
    incidentStateTimelines,
    incidentSeverityChanges = [],
    incidentStates,
    statusPageResources,
    monitorsInGroup,
    isPreviewPage,
    isSummary,
  } = props;

  const timeline: Array<TimelineItem> = [];

  let currentStateStatus: string = incident.currentIncidentState?.name
    ? translateStatusName(
        StateListType.IncidentState,
        incident.currentIncidentState.name,
      )
    : "";
  let currentStatusColor: Color = incident.currentIncidentState?.color || Green;
  let latestStateTimelineDate: Date | null = null;

  const statusPageId: ObjectID | null = StatusPageUtil.getStatusPageId();
  const statusPageIdString: string | null = statusPageId
    ? statusPageId.toString()
    : null;
  const incidentIdString: string | null = incident.id
    ? incident.id.toString()
    : incident._id
      ? incident._id.toString()
      : null;

  if (isSummary) {
    // If this is summary then reverse the order so we show the latest first
    incidentPublicNotes.sort((a: IncidentPublicNote, b: IncidentPublicNote) => {
      return OneUptimeDate.isAfter(a.postedAt!, b.postedAt!) === false ? 1 : -1;
    });

    incidentStateTimelines.sort(
      (a: IncidentStateTimeline, b: IncidentStateTimeline) => {
        const aDate: Date = a.startsAt || a.createdAt!;
        const bDate: Date = b.startsAt || b.createdAt!;
        return OneUptimeDate.isAfter(aDate, bDate) === false ? 1 : -1;
      },
    );
  }

  for (const incidentPublicNote of incidentPublicNotes) {
    if (
      incidentPublicNote.incidentId?.toString() === incident.id?.toString() &&
      incidentPublicNote?.note
    ) {
      const noteIdString: string | null = incidentPublicNote.id
        ? incidentPublicNote.id.toString()
        : incidentPublicNote._id
          ? incidentPublicNote._id.toString()
          : null;

      const attachments: Array<TimelineAttachment> =
        statusPageIdString && incidentIdString && noteIdString
          ? (incidentPublicNote.attachments || [])
              .map((attachment: FileModel) => {
                const attachmentId: string | null = attachment.id
                  ? attachment.id.toString()
                  : attachment._id
                    ? attachment._id.toString()
                    : null;

                if (!attachmentId) {
                  return null;
                }

                const downloadRoute: Route = Route.fromString(
                  StatusPageApiRoute.toString(),
                ).addRoute(
                  `/incident-public-note/attachment/${statusPageIdString}/${incidentIdString}/${noteIdString}/${attachmentId}`,
                );

                return {
                  name: attachment.name || "Attachment",
                  downloadUrl: downloadRoute.toString(),
                };
              })
              .filter(
                (
                  attachment: TimelineAttachment | null,
                ): attachment is TimelineAttachment => {
                  return Boolean(attachment);
                },
              )
          : [];

      timeline.push({
        note: incidentPublicNote?.note,
        date: incidentPublicNote?.postedAt as Date,
        type: TimelineItemType.Note,
        icon: IconProp.Chat,
        iconColor: Gray500,
        ...(attachments.length > 0
          ? {
              attachments,
            }
          : {}),
      });

      // If this incident is a sumamry then don't include all the notes .
      if (isSummary) {
        break;
      }
    }
  }

  for (const incidentStateTimeline of incidentStateTimelines) {
    if (
      incidentStateTimeline.incidentId?.toString() ===
        incident.id?.toString() &&
      incidentStateTimeline.incidentState
    ) {
      timeline.push({
        state: incidentStateTimeline.incidentState,
        stateDisplayName: translateStatusName(
          StateListType.IncidentState,
          incidentStateTimeline.incidentState.name,
        ),
        date:
          incidentStateTimeline?.startsAt ||
          (incidentStateTimeline?.createdAt as Date),
        type: TimelineItemType.StateChange,
        /*
         * Resolved, then acknowledged - the acknowledged state or one placed
         * after it, short of resolved - by the two rules
         * (Common/Utils/ResolvedState, Common/Utils/AcknowledgedState).
         */
        icon: incidentStateTimeline.incidentState.isCreatedState
          ? IconProp.Alert
          : ResolvedStateUtil.isResolved({
                list: StateListType.IncidentState,
                states: incidentStates,
                stateId:
                  incidentStateTimeline.incidentStateId ||
                  incidentStateTimeline.incidentState.id,
              })
            ? IconProp.CheckCircle
            : AcknowledgedStateUtil.isAcknowledged({
                  list: StateListType.IncidentState,
                  states: incidentStates,
                  stateId:
                    incidentStateTimeline.incidentStateId ||
                    incidentStateTimeline.incidentState.id,
                })
              ? IconProp.TransparentCube
              : IconProp.ArrowCircleRight,
        iconColor: incidentStateTimeline.incidentState.color || Gray500,
      });

      const timelineDate: Date =
        incidentStateTimeline?.startsAt ||
        (incidentStateTimeline?.createdAt as Date);

      if (
        !incident.currentIncidentState?.name &&
        (!latestStateTimelineDate ||
          OneUptimeDate.isAfter(timelineDate, latestStateTimelineDate))
      ) {
        latestStateTimelineDate = timelineDate;
        currentStateStatus = translateStatusName(
          StateListType.IncidentState,
          incidentStateTimeline.incidentState?.name,
        );
        currentStatusColor =
          incidentStateTimeline.incidentState?.color || Green;
      }

      // If this incident is a sumamry then don't include all the notes .
      if (isSummary) {
        break;
      }
    }
  }

  for (const severityChange of incidentSeverityChanges) {
    if (
      severityChange.incidentId?.toString() === incident.id?.toString() &&
      severityChange.incidentSeverityChangedToName
    ) {
      timeline.push({
        title: i18n.t("incidents.severityChanged", {
          from: translateStatusName(
            StateListType.IncidentSeverity,
            severityChange.incidentSeverityChangedFromName || EMPTY_VALUE_MARK,
          ),
          to: translateStatusName(
            StateListType.IncidentSeverity,
            severityChange.incidentSeverityChangedToName,
          ),
          defaultValue: "Severity changed from {{from}} to {{to}}",
        }),
        date:
          severityChange.postedAt ||
          (severityChange.createdAt as Date) ||
          OneUptimeDate.getCurrentDate(),
        type: TimelineItemType.Note,
        icon: IconProp.Alert,
        iconColor: Red,
      });
    }
  }

  /*
   * The postmortem is on the status page while Publish on Status Page is on
   * and its note says something: the same rule the server notifies
   * subscribers by (IncidentPostmortemPublication).
   */
  if (
    incident.postmortemNote &&
    IncidentPostmortemPublication.isPublished(incident)
  ) {
    const postmortemDate: Date =
      incident.postmortemPostedAt ||
      (incident.updatedAt as Date | undefined) ||
      incident.declaredAt ||
      (incident.createdAt as Date);

    const attachments: Array<TimelineAttachment> =
      statusPageIdString && incidentIdString
        ? (incident.postmortemAttachments || [])
            .map((attachment: FileModel) => {
              const attachmentId: string | null = attachment.id
                ? attachment.id.toString()
                : attachment._id
                  ? attachment._id.toString()
                  : null;

              if (!attachmentId) {
                return null;
              }

              const downloadRoute: Route = Route.fromString(
                StatusPageApiRoute.toString(),
              ).addRoute(
                `/incident/postmortem/attachment/${statusPageIdString}/${incidentIdString}/${attachmentId}`,
              );

              return {
                name: attachment.name || "Attachment",
                downloadUrl: downloadRoute.toString(),
              };
            })
            .filter(
              (
                attachment: TimelineAttachment | null,
              ): attachment is TimelineAttachment => {
                return Boolean(attachment);
              },
            )
        : [];

    timeline.push({
      note: incident.postmortemNote,
      date: postmortemDate,
      type: TimelineItemType.Note,
      icon: IconProp.DocumentCheck,
      iconColor: Gray500,
      title: i18n.t("incidents.postmortem"),
      highlight: true,
      ...(attachments.length > 0
        ? {
            attachments,
          }
        : {}),
    });
  }

  timeline.sort((a: TimelineItem, b: TimelineItem) => {
    return OneUptimeDate.isAfter(a.date, b.date) === true ? 1 : -1;
  });

  const monitorIdsInThisIncident: Array<string | undefined> =
    incident.monitors?.map((monitor: Monitor) => {
      return monitor._id;
    }) || [];

  let namesOfResources: Array<StatusPageResource> = statusPageResources.filter(
    (resource: StatusPageResource) => {
      return monitorIdsInThisIncident.includes(resource.monitorId?.toString());
    },
  );

  // add names of the groups as well.
  namesOfResources = namesOfResources.concat(
    statusPageResources.filter((resource: StatusPageResource) => {
      if (!resource.monitorGroupId) {
        return false;
      }

      const monitorGroupId: string = resource.monitorGroupId.toString();

      const monitorIdsInThisGroup: Array<ObjectID> =
        monitorsInGroup[monitorGroupId]! || [];

      for (const monitorId of monitorIdsInThisGroup) {
        if (
          monitorIdsInThisIncident.find((id: string | undefined) => {
            return id?.toString() === monitorId.toString();
          })
        ) {
          return true;
        }
      }

      return false;
    }),
  );

  const incidentDeclaredAt: Date | undefined =
    incident.declaredAt || (incident.createdAt as Date | undefined);

  const data: EventItemComponentProps = {
    eventTitle: incident.title || "",
    eventDescription: incident.description,
    eventResourcesAffected: namesOfResources.map((i: StatusPageResource) => {
      return getAffectedResourceLabel(i);
    }),
    eventTimeline: timeline,
    eventType: i18n.t("incidents.singular"),
    eventViewRoute: !isSummary
      ? undefined
      : RouteUtil.populateRouteParams(
          isPreviewPage
            ? (RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route)
            : (RouteMap[PageMap.INCIDENT_DETAIL] as Route),
          incident.id!,
        ),
    isDetailItem: !isSummary,
    /*
     * A private page serves its attachments behind the reader's session,
     * whose access cookie lapses while the page sits open, so a click
     * refreshes the session before the file loads. Public pages keep plain
     * links.
     */
    attachmentRefreshSession: StatusPageUtil.isPrivateStatusPage()
      ? (): Promise<boolean> => {
          return API.refreshSession();
        }
      : undefined,
    currentStatus: currentStateStatus,
    currentStatusColor: currentStatusColor,
    anotherStatusColor: incident.incidentSeverity?.color || undefined,
    anotherStatus: translateStatusName(
      StateListType.IncidentSeverity,
      incident.incidentSeverity?.name,
    ),
    eventSecondDescription: incidentDeclaredAt
      ? // One sentence, the date where the reader's language puts it (#8076).
        i18n.t("incidents.declaredAtTime", {
          time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            incidentDeclaredAt,
          ),
        })
      : "",
    eventTypeColor: Red,
    labels:
      incident.labels?.map((label: Label) => {
        return {
          name: label.name!,
          color: label.color!,
        };
      }) || [],
    partOf: (props.partOfEpisodes || []).map((episode: PartOfEpisode) => {
      return {
        title: episode.title,
        route: getIncidentRoute({
          id: new ObjectID(episode.id),
          isPreviewPage: isPreviewPage,
        }),
      };
    }),
  };

  return data;
};

// Episode Event Item Helper
type GetEpisodeEventItemFunctionProps = {
  episode: IncidentEpisode;
  episodePublicNotes: Array<IncidentEpisodePublicNote>;
  episodeStateTimelines: Array<IncidentEpisodeStateTimeline>;
  /*
   * The project's incident states: a timeline row in the project's resolved
   * state, or in one placed after it, shows the resolved check
   * (Common/Utils/ResolvedState).
   */
  incidentStates: Array<IncidentState>;
  statusPageResources: Array<StatusPageResource>;
  monitorsInGroup: Dictionary<Array<ObjectID>>;
  isPreviewPage: boolean;
  isSummary: boolean;
  statusPageId?: ObjectID | undefined;
  /*
   * On a page that shows incidents too, the incidents of the episode the
   * page shows (Utils/IncidentGrouping): its own page lists them, open, and
   * on a page that groups incidents by episode, its card on a list, folded.
   */
  incidents?: Array<Incident> | undefined;
};

type GetEpisodeEventItemFunction = (
  props: GetEpisodeEventItemFunctionProps,
) => EventItemComponentProps;

export const getEpisodeEventItem: GetEpisodeEventItemFunction = (
  props: GetEpisodeEventItemFunctionProps,
): EventItemComponentProps => {
  const {
    episode,
    episodePublicNotes,
    episodeStateTimelines,
    incidentStates,
    statusPageResources,
    monitorsInGroup,
    isPreviewPage,
    isSummary,
    statusPageId,
  } = props;

  const statusPageIdString: string | null = statusPageId
    ? statusPageId.toString()
    : null;
  const episodeIdString: string | null = episode.id
    ? episode.id.toString()
    : episode._id
      ? episode._id.toString()
      : null;

  // Get monitor IDs from episode (computed by backend from member incidents)
  const episodeMonitors: Array<{ _id?: string }> =
    (episode as any).monitors || [];
  const monitorIdsInThisEpisode: Array<string | undefined> =
    episodeMonitors.map((monitor: { _id?: string }) => {
      return monitor._id;
    });

  // Get affected resources from status page resources
  let namesOfResources: Array<StatusPageResource> = statusPageResources.filter(
    (resource: StatusPageResource) => {
      return monitorIdsInThisEpisode.includes(resource.monitorId?.toString());
    },
  );

  // Add names of the groups as well
  namesOfResources = namesOfResources.concat(
    statusPageResources.filter((resource: StatusPageResource) => {
      if (!resource.monitorGroupId) {
        return false;
      }

      const monitorGroupId: string = resource.monitorGroupId.toString();

      const monitorIdsInThisGroup: Array<ObjectID> =
        monitorsInGroup[monitorGroupId]! || [];

      for (const monitorId of monitorIdsInThisGroup) {
        if (
          monitorIdsInThisEpisode.find((id: string | undefined) => {
            return id?.toString() === monitorId.toString();
          })
        ) {
          return true;
        }
      }

      return false;
    }),
  );

  const timeline: Array<TimelineItem> = [];

  let currentStateStatus: string = episode.currentIncidentState?.name
    ? translateStatusName(
        StateListType.IncidentState,
        episode.currentIncidentState.name,
      )
    : "";
  let currentStatusColor: Color = episode.currentIncidentState?.color || Green;
  let latestStateTimelineDate: Date | null = null;

  if (isSummary) {
    // If this is summary then reverse the order so we show the latest first
    episodePublicNotes.sort(
      (a: IncidentEpisodePublicNote, b: IncidentEpisodePublicNote) => {
        return OneUptimeDate.isAfter(a.postedAt!, b.postedAt!) === false
          ? 1
          : -1;
      },
    );

    episodeStateTimelines.sort(
      (a: IncidentEpisodeStateTimeline, b: IncidentEpisodeStateTimeline) => {
        const aDate: Date = a.startsAt || a.createdAt!;
        const bDate: Date = b.startsAt || b.createdAt!;
        return OneUptimeDate.isAfter(aDate, bDate) === false ? 1 : -1;
      },
    );
  }

  for (const episodePublicNote of episodePublicNotes) {
    if (
      episodePublicNote.incidentEpisodeId?.toString() ===
        episode.id?.toString() &&
      episodePublicNote?.note
    ) {
      const noteIdString: string | null = episodePublicNote.id
        ? episodePublicNote.id.toString()
        : episodePublicNote._id
          ? episodePublicNote._id.toString()
          : null;

      const attachments: Array<TimelineAttachment> =
        statusPageIdString && episodeIdString && noteIdString
          ? (episodePublicNote.attachments || [])
              .map((attachment: FileModel) => {
                const attachmentId: string | null = attachment.id
                  ? attachment.id.toString()
                  : attachment._id
                    ? attachment._id.toString()
                    : null;

                if (!attachmentId) {
                  return null;
                }

                const downloadRoute: Route = Route.fromString(
                  StatusPageApiRoute.toString(),
                ).addRoute(
                  `/incident-episode-public-note/attachment/${statusPageIdString}/${episodeIdString}/${noteIdString}/${attachmentId}`,
                );

                return {
                  name: attachment.name || "Attachment",
                  downloadUrl: downloadRoute.toString(),
                };
              })
              .filter(
                (
                  attachment: TimelineAttachment | null,
                ): attachment is TimelineAttachment => {
                  return Boolean(attachment);
                },
              )
          : [];

      timeline.push({
        note: episodePublicNote?.note,
        date: episodePublicNote?.postedAt as Date,
        type: TimelineItemType.Note,
        icon: IconProp.Chat,
        iconColor: Gray500,
        ...(attachments.length > 0
          ? {
              attachments,
            }
          : {}),
      });

      // If this episode is a summary then don't include all the notes.
      if (isSummary) {
        break;
      }
    }
  }

  for (const episodeStateTimeline of episodeStateTimelines) {
    if (
      episodeStateTimeline.incidentEpisodeId?.toString() ===
        episode.id?.toString() &&
      episodeStateTimeline.incidentState
    ) {
      timeline.push({
        state: episodeStateTimeline.incidentState,
        stateDisplayName: translateStatusName(
          StateListType.IncidentState,
          episodeStateTimeline.incidentState.name,
        ),
        date:
          episodeStateTimeline?.startsAt ||
          (episodeStateTimeline?.createdAt as Date),
        type: TimelineItemType.StateChange,
        /*
         * Resolved, then acknowledged - the acknowledged state or one placed
         * after it, short of resolved - by the two rules
         * (Common/Utils/ResolvedState, Common/Utils/AcknowledgedState).
         */
        icon: episodeStateTimeline.incidentState.isCreatedState
          ? IconProp.Alert
          : ResolvedStateUtil.isResolved({
                list: StateListType.IncidentState,
                states: incidentStates,
                stateId:
                  episodeStateTimeline.incidentStateId ||
                  episodeStateTimeline.incidentState.id,
              })
            ? IconProp.CheckCircle
            : AcknowledgedStateUtil.isAcknowledged({
                  list: StateListType.IncidentState,
                  states: incidentStates,
                  stateId:
                    episodeStateTimeline.incidentStateId ||
                    episodeStateTimeline.incidentState.id,
                })
              ? IconProp.TransparentCube
              : IconProp.ArrowCircleRight,
        iconColor: episodeStateTimeline.incidentState.color || Gray500,
      });

      const timelineDate: Date =
        episodeStateTimeline?.startsAt ||
        (episodeStateTimeline?.createdAt as Date);

      if (
        !episode.currentIncidentState?.name &&
        (!latestStateTimelineDate ||
          OneUptimeDate.isAfter(timelineDate, latestStateTimelineDate))
      ) {
        latestStateTimelineDate = timelineDate;
        currentStateStatus = translateStatusName(
          StateListType.IncidentState,
          episodeStateTimeline.incidentState?.name,
        );
        currentStatusColor = episodeStateTimeline.incidentState?.color || Green;
      }

      // If this episode is a summary then don't include all the notes.
      if (isSummary) {
        break;
      }
    }
  }

  timeline.sort((a: TimelineItem, b: TimelineItem) => {
    return OneUptimeDate.isAfter(a.date, b.date) === true ? 1 : -1;
  });

  const episodeDeclaredAt: Date | undefined =
    episode.declaredAt || (episode.createdAt as Date | undefined);

  const data: EventItemComponentProps = {
    eventTitle: episode.title || "",
    eventDescription: episode.description,
    eventResourcesAffected: namesOfResources.map((i: StatusPageResource) => {
      return getAffectedResourceLabel(i);
    }),
    eventTimeline: timeline,
    eventType: i18n.t("incidents.singular"),
    eventViewRoute: !isSummary
      ? undefined
      : RouteUtil.populateRouteParams(
          isPreviewPage
            ? (RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route)
            : (RouteMap[PageMap.INCIDENT_DETAIL] as Route),
          episode.id!,
        ),
    isDetailItem: !isSummary,
    /*
     * A private page serves its attachments behind the reader's session,
     * whose access cookie lapses while the page sits open, so a click
     * refreshes the session before the file loads. Public pages keep plain
     * links.
     */
    attachmentRefreshSession: StatusPageUtil.isPrivateStatusPage()
      ? (): Promise<boolean> => {
          return API.refreshSession();
        }
      : undefined,
    currentStatus: currentStateStatus,
    currentStatusColor: currentStatusColor,
    anotherStatusColor: episode.incidentSeverity?.color || undefined,
    anotherStatus: translateStatusName(
      StateListType.IncidentSeverity,
      episode.incidentSeverity?.name,
    ),
    eventSecondDescription: episodeDeclaredAt
      ? // One sentence, the date where the reader's language puts it (#8076).
        i18n.t("incidents.declaredAtTime", {
          time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            episodeDeclaredAt,
          ),
        })
      : "",
    eventTypeColor: Red,
    labels:
      episode.labels?.map((label: Label) => {
        return {
          name: label.name!,
          color: label.color!,
        };
      }) || [],
    relatedEvents: getRelatedIncidents({
      incidents: props.incidents || [],
      isPreviewPage: isPreviewPage,
      isOpenByDefault: !isSummary,
    }),
  };

  return data;
};

// Detail Page Component
const Detail: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { t, i18n: i18nInstance } = useTranslation();
  StatusPageUtil.checkIfUserHasLoggedIn();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [statusPageResources, setStatusPageResources] = useState<
    Array<StatusPageResource>
  >([]);

  // Incident state
  const [incidentPublicNotes, setIncidentPublicNotes] = useState<
    Array<IncidentPublicNote>
  >([]);
  const [incident, setIncident] = useState<Incident | null>(null);
  const [incidentStateTimelines, setIncidentStateTimelines] = useState<
    Array<IncidentStateTimeline>
  >([]);
  const [incidentSeverityChanges, setIncidentSeverityChanges] = useState<
    Array<IncidentFeed>
  >([]);

  // Episode state
  const [episodePublicNotes, setEpisodePublicNotes] = useState<
    Array<IncidentEpisodePublicNote>
  >([]);
  const [episode, setEpisode] = useState<IncidentEpisode | null>(null);
  const [episodeStateTimelines, setEpisodeStateTimelines] = useState<
    Array<IncidentEpisodeStateTimeline>
  >([]);

  const [incidentStates, setIncidentStates] = useState<Array<IncidentState>>(
    [],
  );

  const [parsedData, setParsedData] = useState<EventItemComponentProps | null>(
    null,
  );

  const [monitorsInGroup, setMonitorsInGroup] = useState<
    Dictionary<Array<ObjectID>>
  >({});

  const [isEpisode, setIsEpisode] = useState<boolean>(false);

  /*
   * On a page that shows both incidents and episodes: the episodes an
   * incident is part of, and the incidents an episode lists
   * (Utils/IncidentGrouping, #9181).
   */
  const [partOfEpisodes, setPartOfEpisodes] = useState<Array<PartOfEpisode>>(
    [],
  );
  const [episodeIncidents, setEpisodeIncidents] = useState<Array<Incident>>([]);

  useAsyncEffect(async () => {
    try {
      if (!StatusPageUtil.getStatusPageId()) {
        return;
      }
      setIsLoading(true);

      const id: ObjectID | null = StatusPageUtil.getStatusPageId();

      const itemId: string | undefined =
        Navigation.getLastParamAsObjectID().toString();

      if (!id) {
        throw new BadDataException("Status Page ID is required");
      }

      // First try to fetch as an incident
      let foundIncident: boolean = false;
      let foundEpisode: boolean = false;

      /*
       * The incident lookup is allowed to fail because this id may belong to an
       * episode instead. Hold on to the failure so we can surface it if the episode
       * fallback below does not find anything either.
       */
      let incidentLookupError: unknown = null;

      try {
        /*
         * Read with GET (#12391), the incident and the episode below alike: a
         * page for everyone answers with an ETag that the browser, and any
         * cache in front of OneUptime, keeps for a few seconds; a page that
         * is not is answered no-store, kept by none.
         */
        const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
          url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
            `/incidents/${id.toString()}/${itemId?.toString()}`,
          ),
          headers: API.getDefaultHeaders(),
        });

        if (response.isSuccess()) {
          const data: JSONObject = response.data;

          const incidentPublicNotes: Array<IncidentPublicNote> =
            BaseModel.fromJSONArray(
              (data["incidentPublicNotes"] as JSONArray) || [],
              IncidentPublicNote,
            );

          const rawIncidents: JSONArray =
            (data["incidents"] as JSONArray) || [];

          if (rawIncidents.length > 0) {
            const incident: Incident = BaseModel.fromJSONObject(
              (rawIncidents[0] as JSONObject) || {},
              Incident,
            );

            if (incident && incident.id) {
              foundIncident = true;
              setIsEpisode(false);

              const statusPageResources: Array<StatusPageResource> =
                BaseModel.fromJSONArray(
                  (data["statusPageResources"] as JSONArray) || [],
                  StatusPageResource,
                );

              const incidentStateTimelines: Array<IncidentStateTimeline> =
                BaseModel.fromJSONArray(
                  (data["incidentStateTimelines"] as JSONArray) || [],
                  IncidentStateTimeline,
                );

              const monitorsInGroup: Dictionary<Array<ObjectID>> =
                JSONFunctions.deserialize(
                  (data["monitorsInGroup"] as JSONObject) || {},
                ) as Dictionary<Array<ObjectID>>;

              setMonitorsInGroup(monitorsInGroup);
              setIncidentStates(
                BaseModel.fromJSONArray(
                  (data["incidentStates"] as JSONArray) || [],
                  IncidentState,
                ),
              );
              setIncidentPublicNotes(incidentPublicNotes);
              setIncident(incident);
              setStatusPageResources(statusPageResources);
              setIncidentStateTimelines(incidentStateTimelines);
              setIncidentSeverityChanges(
                BaseModel.fromJSONArray(
                  (data["incidentSeverityChanges"] as JSONArray) || [],
                  IncidentFeed,
                ),
              );
              setPartOfEpisodes(readPartOfEpisodes(data));
            }
          }
        } else {
          incidentLookupError = response;
        }
      } catch (err) {
        // Incident not found, will try episode
        incidentLookupError = err;
      }

      // If not found as incident, try as episode
      if (!foundIncident) {
        try {
          const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
            url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
              `/episodes/${id.toString()}/${itemId?.toString()}`,
            ),
            headers: API.getDefaultHeaders(),
          });

          if (response.isSuccess()) {
            const data: JSONObject = response.data;

            const rawEpisodes: JSONArray =
              (data["episodes"] as JSONArray) || [];

            if (rawEpisodes.length > 0) {
              const rawEpisode: JSONObject =
                (rawEpisodes[0] as JSONObject) || {};
              const episode: IncidentEpisode = BaseModel.fromJSONObject(
                rawEpisode,
                IncidentEpisode,
              );

              // Preserve monitors from raw JSON (not part of model schema)
              if (rawEpisode["monitors"]) {
                (episode as any).monitors = rawEpisode["monitors"];
              }

              if (episode && episode.id) {
                foundEpisode = true;
                setIsEpisode(true);

                const episodePublicNotes: Array<IncidentEpisodePublicNote> =
                  BaseModel.fromJSONArray(
                    (data["episodePublicNotes"] as JSONArray) || [],
                    IncidentEpisodePublicNote,
                  );

                const statusPageResources: Array<StatusPageResource> =
                  BaseModel.fromJSONArray(
                    (data["statusPageResources"] as JSONArray) || [],
                    StatusPageResource,
                  );

                const episodeStateTimelines: Array<IncidentEpisodeStateTimeline> =
                  BaseModel.fromJSONArray(
                    (data["episodeStateTimelines"] as JSONArray) || [],
                    IncidentEpisodeStateTimeline,
                  );

                const monitorsInGroup: Dictionary<Array<ObjectID>> =
                  JSONFunctions.deserialize(
                    (data["monitorsInGroup"] as JSONObject) || {},
                  ) as Dictionary<Array<ObjectID>>;

                setMonitorsInGroup(monitorsInGroup);
                setIncidentStates(
                  BaseModel.fromJSONArray(
                    (data["incidentStates"] as JSONArray) || [],
                    IncidentState,
                  ),
                );
                setEpisodePublicNotes(episodePublicNotes);
                setEpisode(episode);
                setStatusPageResources(statusPageResources);
                setEpisodeStateTimelines(episodeStateTimelines);
                setEpisodeIncidents(
                  getEpisodeIncidents(
                    readEpisodeIncidents(rawEpisodes),
                    episode.id.toString(),
                  ),
                );
              }
            }
          }
        } catch {
          /*
           * Episode not found either. This is only a fallback lookup - it fails on
           * every status page that has episodes turned off - so surfacing its error
           * would be misleading. The empty state below covers this case.
           */
        }
      }

      if (!foundIncident && !foundEpisode && incidentLookupError) {
        throw incidentLookupError;
      }

      setIsLoading(false);
      props.onLoadComplete();
    } catch (err) {
      if (err instanceof HTTPErrorResponse) {
        await StatusPageUtil.checkIfTheUserIsAuthenticated(err);
      }
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    if (isLoading) {
      // parse data;
      setParsedData(null);
      return;
    }

    if (isEpisode && episode) {
      setParsedData(
        getEpisodeEventItem({
          episode,
          episodePublicNotes,
          episodeStateTimelines,
          incidentStates,
          statusPageResources,
          monitorsInGroup,
          isPreviewPage: StatusPageUtil.isPreviewPage(),
          isSummary: false,
          statusPageId: StatusPageUtil.getStatusPageId() || undefined,
          incidents: episodeIncidents,
        }),
      );
    } else if (!isEpisode && incident) {
      setParsedData(
        getIncidentEventItem({
          incident,
          incidentPublicNotes,
          incidentStateTimelines,
          incidentSeverityChanges,
          incidentStates,
          statusPageResources,
          monitorsInGroup,
          isPreviewPage: StatusPageUtil.isPreviewPage(),
          isSummary: false,
          partOfEpisodes: partOfEpisodes,
        }),
      );
    }
  }, [
    isLoading,
    incident,
    episode,
    isEpisode,
    incidentStates,
    incidentSeverityChanges,
    partOfEpisodes,
    episodeIncidents,
    i18nInstance.resolvedLanguage,
  ]);

  /*
   * An episode is an incident to the people reading a status page: "Episode"
   * is the team's word for incidents grouped together, never theirs. The
   * page was titled "Episode Report", and a missing one read "No Episode"
   * (#9122).
   */
  const pageTitle: string = t("incidents.report");
  const hasItem: boolean = isEpisode ? Boolean(episode) : Boolean(incident);

  type RenderPageFunction = (pageContent: ReactElement) => ReactElement;

  /*
   * The page chrome — title and breadcrumbs — comes from static translations,
   * not from the request, so render it immediately and swap only the body
   * between the loading skeleton, an error and the real content. Returning a
   * bare loader instead used to blank the whole page and drag the footer up
   * into the middle of the viewport until the data arrived.
   */
  const renderPage: RenderPageFunction = (
    pageContent: ReactElement,
  ): ReactElement => {
    return (
      <Page
        title={pageTitle}
        isTitleTranslated={true}
        breadcrumbLinks={[
          {
            title: t("nav.overview"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_OVERVIEW] as Route)
                : (RouteMap[PageMap.OVERVIEW] as Route),
            ),
          },
          {
            title: t("incidents.title"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_INCIDENT_LIST] as Route)
                : (RouteMap[PageMap.INCIDENT_LIST] as Route),
            ),
          },
          {
            title: pageTitle,
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route)
                : (RouteMap[PageMap.INCIDENT_DETAIL] as Route),
              Navigation.getLastParamAsObjectID(),
            ),
          },
        ]}
      >
        {pageContent}
      </Page>
    );
  };

  if (isLoading) {
    return renderPage(<EventDetailSkeleton />);
  }

  if (error) {
    return renderPage(<ErrorMessage message={error} />);
  }

  /*
   * Only wait on parsedData when there is something to parse. If neither lookup found
   * anything then parsedData never gets set, so falling through to the empty state
   * below is what keeps this page from loading forever.
   */
  if (hasItem && !parsedData) {
    return renderPage(<EventDetailSkeleton />);
  }

  return renderPage(
    <>
      {hasItem && parsedData ? <EventItem {...parsedData} /> : <></>}
      {!hasItem ? (
        <EmptyState
          id="item-empty-state"
          title={t("incidents.notFoundTitle")}
          description={t("incidents.notFound")}
          icon={IconProp.Alert}
        />
      ) : (
        <></>
      )}
    </>,
  );
};

export default Detail;
