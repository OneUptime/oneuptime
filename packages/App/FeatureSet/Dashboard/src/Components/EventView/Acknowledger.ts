import { ResourceFacet } from "../ResourceOwners/ResourceFacet";
import { buildEntityFacetQuery } from "../ResourceOwners/FacetColumnQuery";
import { FilterOperator } from "../ResourceOwners/FilterChipDropdownTypes";
import {
  loadProjectUserOptions,
  resolveProjectUserOptions,
} from "../ResourceOwners/ProjectUserFacetOptions";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import RecordActorType, {
  RecordActorUtil,
} from "Common/Types/Database/RecordActor";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { RecordActivityActor } from "Common/UI/Components/Detail/DetailRecordActivity";

/*
 * WHO ACKNOWLEDGED AN INCIDENT, AN ALERT OR AN EPISODE.
 *
 * OneUptime keeps it on the record (acknowledgedAt, acknowledgedByUserId,
 * acknowledgedByActorType), as its state timeline says it: whoever moved it
 * out of the states nobody has acknowledged it in, for as long as it stays
 * out of them. So a list of thousands shows it, and finds those of one
 * person, without reading a timeline (#21627).
 *
 * React-free, so the rule is read and tested on its own: AcknowledgedBy
 * draws it.
 */

export type AcknowledgeableRecord =
  | Incident
  | Alert
  | IncidentEpisode
  | AlertEpisode;

export interface Acknowledger {
  // What acknowledged it, by kind, with the person's name when it was one.
  by: RecordActivityActor;
  at: Date;
  // The person's, for their picture.
  userId?: string | undefined;
  hasProfilePicture: boolean;
}

/*
 * Null where nobody has acknowledged it, and where the record says when but
 * not who: before OneUptime kept what made a change, a line of a timeline
 * named a person or nothing, and nothing is not read as anyone.
 */
export const getAcknowledger: (
  record: AcknowledgeableRecord,
) => Acknowledger | null = (
  record: AcknowledgeableRecord,
): Acknowledger | null => {
  const userId: string | undefined =
    record.acknowledgedByUserId?.toString() ||
    record.acknowledgedByUser?.id?.toString();
  const type: RecordActorType | null =
    RecordActorUtil.readType(record.acknowledgedByActorType) ||
    (userId ? RecordActorType.User : null);

  if (!record.acknowledgedAt || !type) {
    return null;
  }

  return {
    by: {
      type: type,
      personName:
        record.acknowledgedByUser?.name?.toString() ||
        record.acknowledgedByUser?.email?.toString() ||
        undefined,
    },
    at: OneUptimeDate.fromString(record.acknowledgedAt),
    userId: userId,
    hasProfilePicture: Boolean(record.acknowledgedByUser?.profilePictureId),
  };
};

/*
 * Whether a record is in the project's Acknowledged state itself, which
 * says what the name under it is (Column.showTitleWhenFolded). Under any
 * later one - Resolved, or a state of the project's own - a bare name reads
 * as whoever moved the record there.
 */
export const isStateSayingAcknowledged: (
  record: AcknowledgeableRecord,
) => boolean = (record: AcknowledgeableRecord): boolean => {
  const state: AlertState | IncidentState | undefined =
    (record as Alert | AlertEpisode).currentAlertState ||
    (record as Incident | IncidentEpisode).currentIncidentState;

  return Boolean(state?.isAcknowledgedState);
};

/*
 * The Acknowledged By chip above those lists: the records one of the people
 * picked acknowledged, or those that none of them did. "Is empty" is those
 * nobody and nothing acknowledged, as the column's dash is: not those of an
 * API key, which have no person's id on them either.
 */
export const getAcknowledgedByFacet: () => ResourceFacet =
  (): ResourceFacet => {
    return {
      key: "acknowledgedByUser",
      queryField: "acknowledgedByUserId",
      emptinessQueryField: "acknowledgedAt",
      label: "Acknowledged By",
      // As the Acknowledge action.
      icon: IconProp.Check,
      isMultiSelect: true,
      searchPlaceholder: "Search people...",
      loadOptions: loadProjectUserOptions,
      resolveOptions: resolveProjectUserOptions,
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEntityFacetQuery(values, operator, true);
      },
    };
  };
