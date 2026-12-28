import BadDataException from "../Exception/BadDataException";
import { JSONObject, ObjectType } from "../JSON";
import ObjectID from "../ObjectID";
import { refusedValue } from "../../Utils/RefusedValue";
import QueryOperator from "./QueryOperator";

/*
 * WHO OWNS A RECORD, AS A FILTER.
 *
 * Monitors, incidents, on-call schedules and every other kind of record with
 * owners of its own keep them in two tables beside it - the people in
 * <Kind>OwnerUser, the teams in <Kind>OwnerTeam - and a list of the kind can
 * be narrowed to the records some of them own:
 *
 *   { owners: new OwnedBy({ userIds: [...], teamIds: [...] }) }
 *   { "owners": { "_type": "OwnedBy", "userIds": [...], "teamIds": [...] } }
 *
 * The server answers it inside the one query that lists the records - a
 * subquery on the owner tables, through their index on the record's id
 * (QueryUtil.serializeQuery, QueryHelper.ownedBy) - so a list filtered by
 * its owners pages, counts and sorts as any other list does, however many
 * records the owners hold. Filtering by owners reads the owner tables, so it
 * is held to their read permission (QueryPermission).
 *
 * Ownership is direct: a person owns the records they are an owner of, and a
 * team the records the team is an owner of. A team's members are not owners
 * of what the team owns, and a team is not an owner of what one of its
 * members owns - the Owner chip lists people and teams apart for that.
 *
 * ME AND MY TEAMS (#12702). Beside the people and teams it names by id, a
 * filter can name whoever reads it - `me`, the person the request is made
 * by - and the teams that person is a member of in the project, `myTeams`:
 *
 *   { "owners": { "_type": "OwnedBy", "me": true, "myTeams": true } }
 *
 * They stay words, not ids, wherever the filter is kept - a saved view
 * shared with the project, a link - and the server reads them for each
 * request from what it knows of the caller (withReader: the signed-in
 * person, and their accepted team memberships as of that request). So a
 * view saved as "Owner is Me" lists the records of whoever opens it, and
 * "My teams" follows a person into and out of teams. They narrow a list as
 * any owner named by id does: every permission still holds, and nobody can
 * name another person's teams this way.
 */
export enum OwnedByMatch {
  // Owned by one or more of the people and teams named.
  AnyOf = "AnyOf",
  // Owned by none of the people and teams named - records without owners too.
  NoneOf = "NoneOf",
  // Owned by someone: at least one person or team.
  AnyOwner = "AnyOwner",
  // Owned by nobody.
  NoOwner = "NoOwner",
}

// The most people and teams one filter names, together.
export const MAX_OWNED_BY_IDS: number = 1000;

// The key every query in OneUptime puts the filter under.
export const OWNED_BY_QUERY_KEY: string = "owners";

// A uuid that stands for an id in the messages below.
const EXAMPLE_UUID: string = "550e8400-e29b-41d4-a716-446655440000";

export interface OwnedByData {
  userIds?: Array<string | ObjectID> | undefined;
  teamIds?: Array<string | ObjectID> | undefined;
  match?: OwnedByMatch | undefined;
  // The person reading the list: an owner as their id in userIds would be.
  me?: boolean | undefined;
  // The teams the person reading is a member of in the project.
  myTeams?: boolean | undefined;
}

/*
 * Who a filter that says me or myTeams is read for: the person a request is
 * made by, and the teams they are a member of in its project
 * (DatabaseCommonInteractionProps.userId and userTeamIds). An API key is no
 * person and has no teams; a request across projects has no one project's
 * teams.
 */
export interface OwnedByReader {
  userId?: string | ObjectID | null | undefined;
  teamIds?: Array<string | ObjectID> | null | undefined;
}

export default class OwnedBy extends QueryOperator<string> {
  private readonly _userIds: Array<string>;
  private readonly _teamIds: Array<string>;
  private readonly _match: OwnedByMatch;
  private readonly _me: boolean;
  private readonly _myTeams: boolean;
  /*
   * Who me and myTeams stand for once the filter is read for a request
   * (withReader); null until then. Never part of its JSON, so a filter kept
   * and sent again is read for whoever sends it.
   */
  private _readerUserIds: Array<string> | null = null;
  private _readerTeamIds: Array<string> | null = null;

  public constructor(data: OwnedByData) {
    super();

    const match: OwnedByMatch = data.match || OwnedByMatch.AnyOf;

    if (!Object.values(OwnedByMatch).includes(match)) {
      throw new BadDataException(
        `Invalid match for "${OWNED_BY_QUERY_KEY}" in the query: ${JSON.stringify(
          refusedValue(match),
        )}. It is one of ${Object.values(OwnedByMatch).join(", ")}.`,
      );
    }

    const userIds: Array<string> = OwnedBy.toIds(data.userIds, "userIds");
    const teamIds: Array<string> = OwnedBy.toIds(data.teamIds, "teamIds");
    const me: boolean = OwnedBy.toFlag(data.me, "me");
    const myTeams: boolean = OwnedBy.toFlag(data.myTeams, "myTeams");

    const namesOwners: boolean =
      match === OwnedByMatch.AnyOf || match === OwnedByMatch.NoneOf;
    const namesSomeone: boolean =
      userIds.length > 0 || teamIds.length > 0 || me || myTeams;

    if (namesOwners && !namesSomeone) {
      throw new BadDataException(
        `"${OWNED_BY_QUERY_KEY}" with match ${match} names at least one person (userIds, or me for the person asking) or team (teamIds, or myTeams for their teams).`,
      );
    }

    if (!namesOwners && namesSomeone) {
      throw new BadDataException(
        `"${OWNED_BY_QUERY_KEY}" with match ${match} asks whether a record has owners at all, so it names no people or teams.`,
      );
    }

    if (userIds.length + teamIds.length > MAX_OWNED_BY_IDS) {
      throw new BadDataException(
        `"${OWNED_BY_QUERY_KEY}" names at most ${MAX_OWNED_BY_IDS} people and teams together.`,
      );
    }

    this._userIds = userIds;
    this._teamIds = teamIds;
    this._match = match;
    this._me = me;
    this._myTeams = myTeams;
  }

  // The people named, as ids (each once). Not the reader me stands for.
  public get userIds(): Array<string> {
    return [...this._userIds];
  }

  // The teams named, as ids (each once). Not the ones myTeams stands for.
  public get teamIds(): Array<string> {
    return [...this._teamIds];
  }

  public get match(): OwnedByMatch {
    return this._match;
  }

  // Whether it names the person reading it.
  public get me(): boolean {
    return this._me;
  }

  // Whether it names the teams of the person reading it.
  public get myTeams(): boolean {
    return this._myTeams;
  }

  // Whether it names people, by id or as me: it reads who owns as people.
  public get namesPeople(): boolean {
    return this._userIds.length > 0 || this._me;
  }

  // Whether it names teams, by id or as myTeams: it reads who owns as teams.
  public get namesTeams(): boolean {
    return this._teamIds.length > 0 || this._myTeams;
  }

  // Whether it is read for a person (me, myTeams) before it is answered.
  public get isReadForReader(): boolean {
    return this._me || this._myTeams;
  }

  /*
   * The filter read for `reader`: me as the person, myTeams as their teams -
   * none when they are in no team, so an AnyOf of their teams alone matches
   * no record and a NoneOf every one. One that says neither is returned as
   * it is. One that says me for a request no person makes, or myTeams for
   * one with no project's teams, is refused: read as naming nobody, it would
   * list every record or none and say nothing of why.
   */
  public withReader(reader: OwnedByReader): OwnedBy {
    if (!this.isReadForReader) {
      return this;
    }

    if (this._me && !reader.userId) {
      throw new BadDataException(
        `"${OWNED_BY_QUERY_KEY}" with me names the person asking, and this request is not made by a signed-in person (an API key is none). Name the people by their IDs, in userIds.`,
      );
    }

    if (this._myTeams && !Array.isArray(reader.teamIds)) {
      throw new BadDataException(
        `"${OWNED_BY_QUERY_KEY}" with myTeams names the teams the person asking is a member of in the project, and this request has none to read: it is not made by a signed-in person in one project. Name the teams by their IDs, in teamIds.`,
      );
    }

    const read: OwnedBy = new OwnedBy({
      match: this._match,
      userIds: this._userIds,
      teamIds: this._teamIds,
      me: this._me,
      myTeams: this._myTeams,
    });

    read._readerUserIds = this._me
      ? OwnedBy.toIds([reader.userId as string | ObjectID], "userIds")
      : null;
    read._readerTeamIds = this._myTeams
      ? OwnedBy.toIds(reader.teamIds as Array<string | ObjectID>, "teamIds")
      : null;

    return read;
  }

  /*
   * The people the server compares the owner tables with: the ones named,
   * and the reader when it says me. A filter that says me and was never read
   * for anyone (withReader) is refused, rather than read as naming nobody.
   */
  public getOwnerUserIds(): Array<string> {
    if (!this._me) {
      return this.userIds;
    }

    if (this._readerUserIds === null) {
      throw OwnedBy.getNotReadForReaderException("me");
    }

    return OwnedBy.union(this._userIds, this._readerUserIds);
  }

  // The teams the server compares the owner tables with: as getOwnerUserIds.
  public getOwnerTeamIds(): Array<string> {
    if (!this._myTeams) {
      return this.teamIds;
    }

    if (this._readerTeamIds === null) {
      throw OwnedBy.getNotReadForReaderException("myTeams");
    }

    return OwnedBy.union(this._teamIds, this._readerTeamIds);
  }

  public override toString(): string {
    return JSON.stringify(this.toJSON());
  }

  /*
   * As the API sends it: me and myTeams only when they are said, so a filter
   * by ids alone reads as it always has - and never who they were read for.
   */
  public override toJSON(): JSONObject {
    return {
      _type: ObjectType.OwnedBy,
      match: this._match,
      userIds: [...this._userIds],
      teamIds: [...this._teamIds],
      ...(this._me ? { me: true } : {}),
      ...(this._myTeams ? { myTeams: true } : {}),
    };
  }

  public static override fromJSON(json: JSONObject): OwnedBy {
    if (json["_type"] !== ObjectType.OwnedBy) {
      throw new BadDataException("Invalid JSON: " + JSON.stringify(json));
    }

    return new OwnedBy({
      match: (json["match"] as OwnedByMatch | undefined) || undefined,
      userIds: OwnedBy.readIds(json["userIds"], "userIds"),
      teamIds: OwnedBy.readIds(json["teamIds"], "teamIds"),
      me: json["me"] as boolean | undefined,
      myTeams: json["myTeams"] as boolean | undefined,
    });
  }

  // What a filter that was never read for anyone is told.
  private static getNotReadForReaderException(
    field: "me" | "myTeams",
  ): BadDataException {
    return new BadDataException(
      `"${OWNED_BY_QUERY_KEY}" with ${field} is read for the person asking, and this one was read for nobody.`,
    );
  }

  // Each id of both lists once, the first list's first.
  private static union(
    first: Array<string>,
    second: Array<string>,
  ): Array<string> {
    const result: Array<string> = [...first];

    for (const id of second) {
      if (!result.includes(id)) {
        result.push(id);
      }
    }

    return result;
  }

  // true or false, left out as false - anything else is refused.
  private static toFlag(value: unknown, field: string): boolean {
    if (value === undefined || value === null) {
      return false;
    }

    if (typeof value !== "boolean") {
      throw new BadDataException(
        `"${field}" of "${OWNED_BY_QUERY_KEY}" in the query is true or false, not ${JSON.stringify(
          refusedValue(
            typeof value === "string" ? value : JSON.stringify(value),
          ),
        )}.`,
      );
    }

    return value;
  }

  /*
   * The ids a JSON array holds: text, or an ObjectID as it is serialized
   * ({"_type": "ObjectID", "value": "..."}). Anything but an array is refused.
   */
  private static readIds(
    value: unknown,
    field: string,
  ): Array<string | ObjectID> | undefined {
    if (value === undefined || value === null) {
      return undefined;
    }

    if (!Array.isArray(value)) {
      throw new BadDataException(
        `"${field}" of "${OWNED_BY_QUERY_KEY}" in the query is a list of IDs.`,
      );
    }

    return value.map((item: unknown): string | ObjectID => {
      if (
        item &&
        typeof item === "object" &&
        (item as JSONObject)["_type"] === ObjectType.ObjectID
      ) {
        return new ObjectID(item as JSONObject);
      }

      return item as string;
    });
  }

  /*
   * Every id as text Postgres reads as a uuid, each once, or the filter is
   * refused with the words every ID filter uses.
   */
  private static toIds(
    ids: Array<string | ObjectID> | undefined,
    field: string,
  ): Array<string> {
    if (ids === undefined || ids === null) {
      return [];
    }

    if (!Array.isArray(ids)) {
      throw new BadDataException(
        `"${field}" of "${OWNED_BY_QUERY_KEY}" in the query is a list of IDs.`,
      );
    }

    const seen: Set<string> = new Set<string>();
    const result: Array<string> = [];

    for (const id of ids) {
      const text: string | null =
        id instanceof ObjectID
          ? id.toString()
          : typeof id === "string"
            ? id
            : null;

      if (text === null || !ObjectID.isValidUUID(text)) {
        throw new BadDataException(
          `Invalid ID for "${OWNED_BY_QUERY_KEY}.${field}" in the query: ${JSON.stringify(
            refusedValue(text === null ? JSON.stringify(id) : text),
          )}. An ID is a UUID, such as "${EXAMPLE_UUID}".`,
        );
      }

      const key: string = text.toLowerCase();

      if (seen.has(key)) {
        continue;
      }

      seen.add(key);
      result.push(key);
    }

    return result;
  }
}
