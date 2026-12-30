import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import User from "../../../Models/DatabaseModels/User";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import MultiSearch from "../../../Types/BaseDatabase/MultiSearch";
import Query from "../../../Types/BaseDatabase/Query";
import Search from "../../../Types/BaseDatabase/Search";
import Select from "../../../Types/BaseDatabase/Select";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import {
  CREATED_BY_USER_COLUMN,
  CREATED_BY_USER_ID_COLUMN,
} from "../../../Types/Database/UserAttribution";
import Email from "../../../Types/Email";
import ExceptionCode from "../../../Types/Exception/ExceptionCode";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI, { ListResult } from "../../Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../Utils/Project";
import { searchForEveryWord } from "../../Utils/SearchWords";
import { getPersonName } from "../Detail/DetailRecordActivity";
import {
  getPeoplePickerKindDefinition,
  PeoplePickerKindDefinition,
} from "../PeoplePicker/PeoplePickerKinds";
import {
  PeoplePickerKind,
  PeoplePickerOption,
} from "../PeoplePicker/PeoplePickerTypes";

/*
 * THE PEOPLE A LIST'S "CREATED BY" FILTER OFFERS (#22020).
 *
 * The filter's picker (EntityDropdown) lists a model's records as the
 * reader types, and reads the ones it holds by their ids. It is given
 * people here:
 *
 *   - the project's own, by name or email, as every people picker finds them
 *     (PeoplePickerKinds): a User is readable by that user alone, and their
 *     membership by the project;
 *   - and whoever has left the project since. What they created still names
 *     them, and is often why the filter is opened, so the list's own records
 *     are asked too, for creators of that name.
 *
 * Nobody learns a name here that the list does not show them: a creator is
 * read off records the reader may read, by the server's own rules, and a
 * read it refuses finds no one. One that failed says nothing of who is
 * there, so whom the filter holds is not taken for gone.
 */

/*
 * How many memberships are read for a page of people - a person has one for
 * each team they are in - and how many records for the creators of a name.
 */
export const MEMBERSHIP_SEARCH_LIMIT: number = 200;
export const CREATOR_SEARCH_LIMIT: number = 100;

// What a picker asks for: the ids it holds, or the text typed in it.
type PeopleQuery = { ids: Array<string> } | { searchText: string };

const readPeopleQuery: (query: Record<string, unknown>) => PeopleQuery = (
  query: Record<string, unknown>,
): PeopleQuery => {
  const ids: unknown = query["_id"];

  if (ids instanceof Includes) {
    return {
      ids: ids.values.map((id: unknown): string => {
        return String(id);
      }),
    };
  }

  // Each word that was typed is a condition of its own (EntityDropdownQuery).
  return {
    searchText: Object.values(query)
      .filter((value: unknown): boolean => {
        return value instanceof Search || value instanceof MultiSearch;
      })
      .map((value: unknown): string => {
        return String((value as Search<string>).value).trim();
      })
      .join(" "),
  };
};

const toNobodyIfRefused: (error: unknown) => [] = (error: unknown): [] => {
  if (
    error instanceof HTTPErrorResponse &&
    error.statusCode === ExceptionCode.NotAuthorizedException
  ) {
    return [];
  }

  throw error;
};

// A person as the picker reads a record: a name, always, and their email.
const toUser: (person: {
  id: string;
  name: string;
  email?: string | undefined;
}) => User = (person: {
  id: string;
  name: string;
  email?: string | undefined;
}): User => {
  const user: User = new User();

  user._id = person.id;
  user.name = new Name(person.name);

  // Said once: whoever has no name is called by their email already.
  if (person.email !== person.name && Email.isValid(person.email || "")) {
    user.email = new Email(person.email!);
  }

  return user;
};

export default class RecordCreatorsAPI {
  private readonly modelType: { new (): BaseModel };
  // The API the list reads its records through.
  private readonly recordsAPI: typeof ModelAPI;

  public constructor(data: {
    modelType: { new (): BaseModel };
    recordsAPI: typeof ModelAPI;
  }) {
    this.modelType = data.modelType;
    this.recordsAPI = data.recordsAPI;
  }

  // The one read a picker makes of a ModelAPI, answered with people.
  public toModelAPI(): typeof ModelAPI {
    return {
      getList: async (options: {
        query: Record<string, unknown>;
        limit: number;
      }): Promise<ListResult<User>> => {
        const people: Array<User> = await this.getPeople(
          readPeopleQuery(options.query),
        );

        return {
          // A whole page tells the picker that a search finds more.
          data: people.slice(0, options.limit),
          count: people.length,
          skip: 0,
          limit: options.limit,
        };
      },
    } as unknown as typeof ModelAPI;
  }

  private async getPeople(query: PeopleQuery): Promise<Array<User>> {
    const members: Array<User> = await this.getMembers(query);
    const memberIds: Array<string> = members.map((user: User): string => {
      return user._id!.toLowerCase();
    });

    if ("ids" in query) {
      const others: Array<Array<User>> = await Promise.all(
        query.ids
          .filter((id: string): boolean => {
            return !memberIds.includes(id.toLowerCase());
          })
          .map((id: string): Promise<Array<User>> => {
            return this.getCreators({
              query: { [CREATED_BY_USER_ID_COLUMN]: new ObjectID(id) },
              limit: 1,
            });
          }),
      );

      return [...members, ...others.flat()];
    }

    // The list the picker opens on is the project's people.
    if (!query.searchText) {
      return members;
    }

    const others: Array<User> = await searchForEveryWord<User>({
      searchText: query.searchText,
      search: (text: string): Promise<Array<User>> => {
        return this.getCreators({
          query: {
            [CREATED_BY_USER_COLUMN]: {
              [text.includes("@") ? "email" : "name"]: new Search(text),
            },
            ...(memberIds.length > 0
              ? {
                  [CREATED_BY_USER_ID_COLUMN]: new IncludesNoneOrNull(
                    memberIds,
                  ),
                }
              : {}),
          },
          limit: CREATOR_SEARCH_LIMIT,
        });
      },
      getTexts: (user: User): Array<string | undefined> => {
        return [user.name?.toString(), user.email?.toString()];
      },
      getKey: (user: User): string => {
        return user._id!;
      },
    }).catch((): Array<User> => {
      // The members found stay on offer.
      return [];
    });

    return [...members, ...others];
  }

  // The project's people. A reader who may not read them is offered none.
  private async getMembers(query: PeopleQuery): Promise<Array<User>> {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return [];
    }

    const people: PeoplePickerKindDefinition = getPeoplePickerKindDefinition(
      PeoplePickerKind.User,
    );

    try {
      const found: Array<PeoplePickerOption> = await ("ids" in query
        ? people.getByIds({ projectId: projectId, ids: query.ids })
        : people.search({
            projectId: projectId,
            searchText: query.searchText,
            limit: MEMBERSHIP_SEARCH_LIMIT,
          }));

      return found.map((option: PeoplePickerOption): User => {
        return toUser({
          id: option.id,
          name: option.name,
          email: option.description,
        });
      });
    } catch (error) {
      return toNobodyIfRefused(error);
    }
  }

  // The people these records name as their creators, each once.
  private async getCreators(data: {
    query: Record<string, unknown>;
    limit: number;
  }): Promise<Array<User>> {
    const creators: Map<string, User> = new Map<string, User>();

    try {
      const result: ListResult<BaseModel> = await this.recordsAPI.getList({
        modelType: this.modelType,
        query: data.query as Query<BaseModel>,
        select: {
          _id: true,
          [CREATED_BY_USER_COLUMN]: { _id: true, name: true, email: true },
        } as Select<BaseModel>,
        limit: data.limit,
        skip: 0,
        sort: {},
      });

      for (const record of result.data) {
        const creator: User | undefined = (
          record as unknown as Record<string, User | undefined>
        )[CREATED_BY_USER_COLUMN];
        const id: string = creator?._id?.toString() || "";
        const name: string = getPersonName(creator);

        if (id && name && !creators.has(id)) {
          creators.set(
            id,
            toUser({ id: id, name: name, email: creator?.email?.toString() }),
          );
        }
      }
    } catch (error) {
      return toNobodyIfRefused(error);
    }

    return [...creators.values()];
  }
}
