import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import { getNotEncryptedSql } from "../../../Types/Database/EncryptedValue";
import ObjectID from "../../../Types/ObjectID";
import nextQueryParameterName from "./QueryParameterName";
import Typeof from "../../../Types/Typeof";
import { FindOperator, Raw } from "typeorm";
import { FindWhereProperty } from "../../../Types/BaseDatabase/Query";
import {
  MAX_WILDCARD_PATTERNS,
  toLikePattern,
} from "../../../Types/BaseDatabase/WildcardPattern";
import { OwnedByMatch } from "../../../Types/BaseDatabase/OwnedBy";
import {
  NAME_WHITE_SPACE_RUN_PATTERN,
  getNameKeySql,
} from "../../../Types/Database/UniqueName";
import buildJSONColumnQuery, {
  JSONColumnQuery,
  escapeLikePattern,
} from "./JSONColumnQuery";

export type { FindOperator };

// White space inside a listed value ("10.0.0.5, 10.0.0.6" lists "10.0.0.6").
const LIST_VALUE_SPACES: RegExp = /\s+/g;

/*
 * The table a many-to-many relation's join table links to (a monitor's
 * labels: Label), the column of it the join table names, and the column
 * that marks its rows deleted, or null when none does
 * (QueryUtil.getManyToManyRelatedTable).
 */
export interface ManyToManyRelatedTable {
  tableName: string;
  columnName: string;
  deleteDateColumnName: string | null;
}

/*
 * One of the two tables a kind's owners are kept in (MonitorOwnerUser,
 * MonitorOwnerTeam): its name, its column naming the record owned
 * (monitorId) and its column naming the owner (userId or teamId).
 */
export interface OwnerTableColumns {
  tableName: string;
  resourceColumnName: string;
  ownerColumnName: string;
}

// The two tables a kind's owners are kept in: its people's, its teams'.
export interface OwnerTablesOfKindColumns {
  userTable: OwnerTableColumns;
  teamTable: OwnerTableColumns;
}

/*
 * A SELECT of the ids of the records some owners own, and the parameters it
 * binds (QueryHelper.getOwnedRecordIdsSelect): what a condition on a column
 * naming records reads them by, in the same statement.
 */
export interface OwnedRecordIdsSelect {
  sql: string;
  parameters: Dictionary<unknown>;
}

/*
 * What the grant conditions on a record's id read: the related entity ids,
 * the record's keys naming other records (each with the join tables that
 * link those records to the ids), and the parents it belongs to through a
 * join table.
 */
export interface LinkedToAnyData {
  values: Array<string | ObjectID>;
  keys: Array<{
    columnName: string;
    joinTables: Array<{
      joinTableName: string;
      ownerColumnName: string;
      relationColumnName: string;
    }>;
  }>;
  parents: Array<{
    // The record -> parent join table.
    parentJoinTableName: string;
    parentOwnerColumnName: string;
    parentRelationColumnName: string;
    // The parent -> related entity join table.
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
  }>;
}

/*
 * No @CaptureSpan here: each method only builds a TypeORM operator, in
 * microseconds, for every query a request or job makes. A span each said
 * nothing and filled OneUptime's own traces; the statement that runs is
 * traced instead (PostgresQuerySpans).
 */
export default class QueryHelper {
  /** Read a boolean whose criteria-backed `true` state is encoded as null. */
  public static booleanForCriteriaBackedRule(
    criteriaColumnName: string,
    value: boolean,
  ): FindWhereProperty<any> {
    if (criteriaColumnName.match(/^[A-Za-z_][A-Za-z0-9_]*$/) === null) {
      throw new Error("Criteria column name must be a plain identifier.");
    }

    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        /*
         * SELECT builders hand Raw the unescaped `Alias.property` path and
         * quote it afterwards, but only where the whole token is `Alias.<known
         * property>`. `Alias."criteria"` is not such a token, so an unquoted
         * qualifier reached Postgres as-is and folded to lowercase, which
         * names no table in FROM ("missing FROM-clause entry for table
         * "incidentreminderrule""). Quote the qualifier here instead.
         *
         * UPDATE and DELETE builders hand Raw the bare property name, with no
         * alias, and there criteria stays a bare quoted column.
         */
        const separatorIndex: number = alias.lastIndexOf(".");
        const qualifier: string =
          separatorIndex >= 0
            ? `${QueryHelper.quoteIdentifier(alias.slice(0, separatorIndex))}.`
            : "";
        const criteriaAlias: string = `${qualifier}"${criteriaColumnName}"`;

        return `((CASE WHEN ${criteriaAlias} IS NULL THEN COALESCE(${alias}, false) ELSE ${alias} IS NULL END) = :${rid})`;
      },
      {
        [rid]: value,
      },
    );
  }

  /*
   * A Postgres quoted identifier. TypeORM 0.3 always hands Raw an unescaped
   * alias; one that is already quoted is kept as is, defensively.
   */
  private static quoteIdentifier(identifier: string): string {
    if (
      identifier.length >= 2 &&
      identifier.startsWith('"') &&
      identifier.endsWith('"')
    ) {
      return identifier;
    }

    return `"${identifier.replace(/"/g, '""')}"`;
  }

  public static modulo(
    moduloBy: number,
    reminder: number,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    const rid2: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} % :${rid} = :${rid2})`;
      },
      {
        [rid]: moduloBy,
        [rid2]: reminder,
      },
    );
  }

  public static findWithSameText(
    text: string | number,
  ): FindWhereProperty<any> {
    let isString: boolean = false;

    if (typeof text === Typeof.String) {
      text = (text as string).toLowerCase().trim();
      isString = true;
    }
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return isString
          ? `(LOWER(${alias}) = :${rid})`
          : `(${alias} = :${rid})`;
      },
      {
        [rid]: `${text}`,
      },
    );
  }

  /*
   * A name column holding the name `name` reads as (Types/Database/
   * UniqueName, #9674): the same whatever its case, the white space around
   * it, and how much - or which kind of - white space stands between its
   * words. Both sides are read the same way in Postgres, so a name a project
   * already holds is matched however it was saved: "Tenants ", "TENANTS"
   * and "Tenants" are one name. findWithSameText compares case alone, and
   * only after trimming the name it is handed.
   */
  public static findWithSameName(name: string): FindWhereProperty<any> {
    const nameRid: string = nextQueryParameterName();
    const patternRid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        return `(${getNameKeySql({
          textSql: alias,
          patternSql: `:${patternRid}`,
        })} = ${getNameKeySql({
          textSql: `CAST(:${nameRid} AS TEXT)`,
          patternSql: `:${patternRid}`,
        })})`;
      },
      {
        [nameRid]: `${name}`,
        [patternRid]: NAME_WHITE_SPACE_RUN_PATTERN,
      },
    );
  }

  /*
   * Case-insensitive `IN (...)` — the multi-value twin of
   * findWithSameText. Used where a user-typed identifier has to match an
   * ingest-stamped name that may differ only by case (monitor step
   * configs vs. the resource rows discovered from telemetry), and where
   * issuing one findOneBy per identifier would cost a round-trip each.
   *
   * An empty list would compile to `IN ()`, which is a syntax error, so
   * callers must not pass one; they have nothing to look up anyway.
   */
  public static findWithSameTextAnyOf(
    texts: Array<string>,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();

    const normalizedTexts: Array<string> = texts.map((text: string): string => {
      return text.toLowerCase().trim();
    });

    return Raw(
      (alias: string) => {
        return `(LOWER(${alias}) IN (:...${rid}))`;
      },
      {
        [rid]: normalizedTexts,
      },
    );
  }

  /*
   * Case-insensitive "starts with any of these" - the prefix twin of
   * findWithSameTextAnyOf: the hosts whose name is one of these bare names
   * and a domain (web-1 for web-1.acme.internal). Each prefix is bound as a
   * parameter with LIKE's own characters escaped, so a prefix holding "_" or
   * "%" matches only itself. Callers must not pass an empty list.
   */
  public static startsWithAnyOf(
    prefixes: Array<string>,
  ): FindWhereProperty<any> {
    const parameters: Dictionary<string> = {};
    const names: Array<string> = [];

    for (const prefix of prefixes) {
      const rid: string = nextQueryParameterName();
      parameters[rid] = `${escapeLikePattern(prefix.toLowerCase().trim())}%`;
      names.push(rid);
    }

    return Raw((alias: string) => {
      return `(${names
        .map((rid: string): string => {
          return `LOWER(${alias}) LIKE :${rid}`;
        })
        .join(" OR ")})`;
    }, parameters);
  }

  /*
   * A column whose text holds any of these texts anywhere, compared without
   * case: the monitors whose steps mention "web-1" or "203.0.113.7", read
   * before each is held to the hosts it really checks (a substring is a
   * candidate, never a match). The texts are one bound parameter, folded,
   * trimmed and deduplicated, with LIKE's own characters escaped so "%" or
   * "_" in a text matches only itself. An empty list matches nothing.
   */
  public static textContainsAnyOf(
    texts: Array<string>,
  ): FindWhereProperty<any> {
    const patterns: Array<string> = Array.from(
      new Set(
        texts
          .map((text: string): string => {
            return (text || "").toLowerCase().trim();
          })
          .filter((text: string): boolean => {
            return text.length > 0;
          }),
      ),
    ).map((text: string): string => {
      return `%${escapeLikePattern(text)}%`;
    });

    if (patterns.length === 0) {
      return Raw(() => {
        return "TRUE = FALSE";
      }, {});
    }

    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        return `(CAST(${alias} AS TEXT) ILIKE ANY (CAST(:${rid} AS text[])))`;
      },
      {
        [rid]: patterns,
      },
    );
  }

  /*
   * A text column holding a list of values separated by commas - a host's
   * addresses ("10.0.0.5, 10.0.0.6"), a device's Other Addresses - that
   * lists any of these texts WHOLE, compared without case: "10.0.0.1" is in
   * "10.0.0.1, 10.0.0.2" and not in "10.0.0.10, 10.0.0.2", which a
   * substring search would claim. Spaces around the commas are not part of
   * a value. The texts are one bound parameter; an empty list matches
   * nothing.
   */
  public static listsAnyOf(texts: Array<string>): FindWhereProperty<any> {
    const values: Array<string> = Array.from(
      new Set(
        texts
          .map((text: string): string => {
            return (text || "").toLowerCase().replace(LIST_VALUE_SPACES, "");
          })
          .filter((text: string): boolean => {
            return text.length > 0;
          }),
      ),
    );

    if (values.length === 0) {
      return Raw(() => {
        return "TRUE = FALSE";
      }, {});
    }

    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        return `(string_to_array(regexp_replace(LOWER(CAST(${alias} AS TEXT)), '\\s+', '', 'g'), ',') && CAST(:${rid} AS text[]))`;
      },
      {
        [rid]: values,
      },
    );
  }

  /*
   * A jsonb array of objects holding an object whose `key` is one of these
   * texts, compared without case: the security cases whose entities name
   * "web-1", however an event spelled it ("WEB-1"). `exactTexts`, when
   * given, are compared as written instead: an ARN or a Google Cloud
   * resource name, which another case makes another resource (#10034). The
   * key and the texts are bound parameters; anything that is not an array
   * of objects matches nothing rather than aborting the query. Callers must
   * not pass empty lists only.
   */
  public static jsonArrayObjectsHaveTextAnyOf(data: {
    key: string;
    texts: Array<string>;
    exactTexts?: Array<string> | undefined;
  }): FindWhereProperty<any> {
    const keyParameter: string = nextQueryParameterName();
    const textsParameter: string = nextQueryParameterName();
    const exactTextsParameter: string = nextQueryParameterName();
    const exactTexts: Array<string> = (data.exactTexts || []).map(
      (text: string): string => {
        return text.trim();
      },
    );

    return Raw(
      (alias: string): string => {
        const value: string = `json_array_item.item ->> :${keyParameter}`;
        const matches: string =
          exactTexts.length > 0
            ? `(LOWER(${value}) = ANY(CAST(:${textsParameter} AS text[])) OR ${value} = ANY(CAST(:${exactTextsParameter} AS text[])))`
            : `LOWER(${value}) = ANY(CAST(:${textsParameter} AS text[]))`;

        return `(EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(${alias}) = 'array' THEN ${alias} ELSE '[]'::jsonb END) AS json_array_item(item) WHERE jsonb_typeof(json_array_item.item) = 'object' AND ${matches}))`;
      },
      {
        [keyParameter]: data.key,
        [textsParameter]: data.texts.map((text: string): string => {
          return text.toLowerCase().trim();
        }),
        ...(exactTexts.length > 0 ? { [exactTextsParameter]: exactTexts } : {}),
      },
    );
  }

  public static isNull(): any {
    return Raw((alias: string) => {
      return `(${alias} IS NULL)`;
    });
  }

  public static notNull(): any {
    return Raw((alias: string) => {
      return `(${alias} IS NOT NULL)`;
    });
  }

  public static equalToOrNull(
    value: string | ObjectID | Array<string | ObjectID>,
  ): FindWhereProperty<any> {
    const rid: Array<string> = [];
    const valuesObj: Dictionary<string> = {};

    if (Array.isArray(value)) {
      for (const item of value) {
        const temp: string = nextQueryParameterName();
        rid.push(temp);
        valuesObj[temp] = item.toString();
      }
    } else {
      const temp: string = nextQueryParameterName();
      rid.push(temp);
      valuesObj[temp] = value.toString();
    }

    // construct string

    type ConstructQueryFunction = (alias: string) => string;

    const constructQuery: ConstructQueryFunction = (alias: string): string => {
      let query: string = "(";

      query += rid
        .map((item: string) => {
          return `${alias} = :${item}`;
        })
        .join(" or ");

      query += ` or ${alias} IS NULL)`;

      return query;
    };

    return Raw(
      (alias: string) => {
        return constructQuery(alias);
      },
      {
        ...valuesObj,
      },
    );
  }

  /*
   * A presented key stored as written, before its column was kept encrypted:
   * equal to `value`, and no ciphertext. A key as written is never a
   * ciphertext, so this finds what the equality finds. It says so anyway:
   * the index such keys are found by holds only them (getNotEncryptedSql,
   * #12210), and Postgres reads a partial index only for a query that says
   * its WHERE. DatabaseService.findOneByPresentedKey's lookup as written.
   */
  public static equalsStoredAsWritten(
    value: string | ObjectID,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        return `(${alias} = :${rid} AND ${getNotEncryptedSql(alias)})`;
      },
      {
        [rid]: value.toString(),
      },
    );
  }

  public static notEquals(value: string | ObjectID): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} != :${rid})`;
      },
      {
        [rid]: value.toString(),
      },
    );
  }

  /*
   * Anything but this value, an empty column included (NotEqualOrNull,
   * #10399): `!=` alone is not true of NULL, so notEquals leaves empty rows
   * out. Postgres's IS DISTINCT FROM, written as notInOrNull writes its own.
   */
  public static notEqualsOrNull(
    value: string | ObjectID,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} != :${rid} OR ${alias} IS NULL)`;
      },
      {
        [rid]: value.toString(),
      },
    );
  }

  /*
   * Contains, starts with, ends with and does not contain read what was
   * typed literally: a `%` or `_` in it is escaped, as ClickHouse's
   * compiler escapes it (Statement.serializeValue) and as searchAllWords
   * and the search grammar's own wildcard (`*`, toLikePattern) do. They
   * read them as LIKE wildcards before, so "100% full" also matched
   * "100 is not full" in a Postgres list while the ClickHouse chart beside
   * it matched it literally (#10545).
   */
  public static search(name: string): FindWhereProperty<any> {
    name = escapeLikePattern(name.toLowerCase().trim());
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `((CAST(${alias} AS TEXT) ILIKE :${rid}))`;
      },
      {
        [rid]: `%${name}%`,
      },
    );
  }

  /*
   * Every word has to appear somewhere in the column, in any order.
   *
   * `search` is one substring, so "michigan 104822" misses a row called
   * "Unit 104822 - Michigan Ave" even though both words are in it. Here each
   * word gets its own ILIKE, AND-joined, which is how people recall a name
   * they half remember.
   *
   * A word is matched literally: a `%` or `_` somebody typed is escaped
   * rather than read as a wildcard.
   *
   * No words matches NOTHING. An AND over zero predicates is vacuously true,
   * and "every row in the table" is never what an empty search box meant.
   */
  public static searchAllWords(words: Array<string>): FindWhereProperty<any> {
    const rids: Array<string> = [];
    const valuesObj: Dictionary<string> = {};

    for (const word of words) {
      const trimmed: string = (word || "").trim();
      if (!trimmed) {
        continue;
      }
      const rid: string = nextQueryParameterName();
      rids.push(rid);
      valuesObj[rid] = `%${escapeLikePattern(trimmed)}%`;
    }

    if (rids.length === 0) {
      return Raw(() => {
        return `TRUE = FALSE`; // this will always return false
      }, {});
    }

    return Raw(
      (alias: string) => {
        const conditions: string = rids
          .map((rid: string) => {
            return `CAST(${alias} AS TEXT) ILIKE :${rid}`;
          })
          .join(" AND ");
        return `(${conditions})`;
      },
      {
        ...valuesObj,
      },
    );
  }

  /**
   * Searches the provided entity property names with a single OR-joined ILIKE.
   *
   * IMPORTANT: emit unquoted `alias.propertyName` references and let
   * TypeORM's `replacePropertyNamesForTheWholeQuery` post-processor escape
   * the table alias and translate property names → DB column names. Pre-
   * quoting (e.g. `Incident."title"`) bypasses that pass, which leaves an
   * unquoted `Incident` in the final SQL — Postgres then lowercases it and
   * fails with `missing FROM-clause entry for table "incident"`.
   */
  public static multiSearch(
    entityPropertyNames: Array<string>,
    value: string,
  ): FindWhereProperty<any> {
    const trimmed: string = escapeLikePattern(value.toLowerCase().trim());
    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        const tableAlias: string = alias.includes(".")
          ? (alias.split(".")[0] as string)
          : alias;

        const orConditions: string = entityPropertyNames
          .map((field: string) => {
            return `(CAST(${tableAlias}.${field} AS TEXT) ILIKE :${rid})`;
          })
          .join(" OR ");

        return `(${orConditions})`;
      },
      {
        [rid]: `%${trimmed}%`,
      },
    );
  }

  /*
   * Any of these entity properties holds `text` as typed - without case,
   * "%" and "_" matching only themselves - or matches `pattern`, a Postgres
   * regular expression read without case (`~*`). Set on any one property,
   * as multiSearch is: its SQL names them all. Each value is one bound
   * parameter. With no text and no pattern it matches nothing.
   *
   * Search by meaning (Server/Utils/AI/MeaningSearch) asks it for the
   * records that say what a question says, in any of the words that say it.
   */
  public static multiSearchOrPattern(
    entityPropertyNames: Array<string>,
    data: { text: string; pattern: string | null },
  ): FindWhereProperty<any> {
    const text: string = (data.text || "").toLowerCase().trim();
    const pattern: string = data.pattern || "";

    if ((!text && !pattern) || entityPropertyNames.length === 0) {
      return Raw(() => {
        return "TRUE = FALSE";
      }, {});
    }

    const textRid: string = nextQueryParameterName();
    const patternRid: string = nextQueryParameterName();
    const parameters: Dictionary<string> = {};

    if (text) {
      parameters[textRid] = `%${escapeLikePattern(text)}%`;
    }

    if (pattern) {
      parameters[patternRid] = pattern;
    }

    return Raw((alias: string) => {
      const tableAlias: string = alias.includes(".")
        ? (alias.split(".")[0] as string)
        : alias;

      const orConditions: Array<string> = [];

      for (const field of entityPropertyNames) {
        if (text) {
          orConditions.push(
            `(CAST(${tableAlias}.${field} AS TEXT) ILIKE :${textRid})`,
          );
        }

        if (pattern) {
          orConditions.push(
            `(CAST(${tableAlias}.${field} AS TEXT) ~* :${patternRid})`,
          );
        }
      }

      return `(${orConditions.join(" OR ")})`;
    }, parameters);
  }

  public static notContains(name: string): FindWhereProperty<any> {
    name = escapeLikePattern(name.toLowerCase().trim());
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(CAST(${alias} AS TEXT) NOT ILIKE :${rid} OR ${alias} IS NULL)`;
      },
      {
        [rid]: `%${name}%`,
      },
    );
  }

  public static startsWith(name: string): FindWhereProperty<any> {
    name = escapeLikePattern(name.toLowerCase().trim());
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(CAST(${alias} AS TEXT) ILIKE :${rid})`;
      },
      {
        [rid]: `${name}%`,
      },
    );
  }

  public static endsWith(name: string): FindWhereProperty<any> {
    name = escapeLikePattern(name.toLowerCase().trim());
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(CAST(${alias} AS TEXT) ILIKE :${rid})`;
      },
      {
        [rid]: `%${name}`,
      },
    );
  }

  /*
   * Glob matching (`api-*`, `*.internal`). The pattern comes from
   * `toLikePattern`, which is also what the ClickHouse side uses, so a
   * wildcard filter means the same thing on a Postgres model and on a
   * telemetry model. Unlike the helpers above, the value is NOT lowercased
   * first: `ILIKE` is already case-insensitive, and lowercasing would corrupt
   * a `\A` escape into `\a`.
   */
  public static wildcard(glob: string): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(CAST(${alias} AS TEXT) ILIKE :${rid})`;
      },
      {
        [rid]: toLikePattern(glob.trim()),
      },
    );
  }

  /*
   * The negation lets NULL through explicitly: a row with no value at all
   * trivially does not match a glob, but `NULL ILIKE ...` is NULL, which
   * would filter it out. Mirrors `notContains` above.
   */
  public static notWildcard(glob: string): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(CAST(${alias} AS TEXT) NOT ILIKE :${rid} OR ${alias} IS NULL)`;
      },
      {
        [rid]: toLikePattern(glob.trim()),
      },
    );
  }

  /*
   * Any of several globs - a search's `(a* OR b*)`, or a value and the same
   * value with an IP address's Hash token in it (HashedAddressSearch,
   * #10418): one ILIKE per glob, OR-ed in brackets, as ClickHouse compiles
   * a Wildcard of several (StatementGenerator.buildIlikeDisjunction). A
   * Wildcard of several used to reach Postgres as its toString(), one
   * pattern "(a OR b)" that matched nothing.
   */
  public static wildcardAny(globs: Array<string>): FindWhereProperty<any> {
    if (globs.length === 1) {
      return QueryHelper.wildcard(globs[0]!);
    }

    const { names, parameters } = QueryHelper.likePatternParameters(globs);

    return Raw((alias: string) => {
      return `(${names
        .map((rid: string): string => {
          return `CAST(${alias} AS TEXT) ILIKE :${rid}`;
        })
        .join(" OR ")})`;
    }, parameters);
  }

  /*
   * None of several globs: a row that matches none of them, or has no value
   * at all - which matches none - as notWildcard lets NULL through.
   */
  public static notWildcardAny(globs: Array<string>): FindWhereProperty<any> {
    if (globs.length === 1) {
      return QueryHelper.notWildcard(globs[0]!);
    }

    const { names, parameters } = QueryHelper.likePatternParameters(globs);

    return Raw((alias: string) => {
      return `((${names
        .map((rid: string): string => {
          return `CAST(${alias} AS TEXT) NOT ILIKE :${rid}`;
        })
        .join(" AND ")}) OR ${alias} IS NULL)`;
    }, parameters);
  }

  // Each glob's LIKE pattern, bound under a name of its own; as many as one filter may carry.
  private static likePatternParameters(globs: Array<string>): {
    names: Array<string>;
    parameters: Record<string, string>;
  } {
    if (globs.length > MAX_WILDCARD_PATTERNS) {
      throw new BadDataException(
        `A wildcard filter can hold at most ${MAX_WILDCARD_PATTERNS} patterns. Filter by fewer at once.`,
      );
    }

    const parameters: Record<string, string> = {};
    const names: Array<string> = globs.map((glob: string): string => {
      let rid: string = nextQueryParameterName();

      while (Object.prototype.hasOwnProperty.call(parameters, rid)) {
        rid = nextQueryParameterName();
      }

      parameters[rid] = toLikePattern(glob.trim());

      return rid;
    });

    return { names, parameters };
  }

  public static all(values: Array<string | ObjectID>): FindWhereProperty<any> {
    values = values.map((value: string | ObjectID) => {
      return value.toString();
    });
    const rid: string = nextQueryParameterName();

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = FALSE`; // this will always return false
      }, {});
    }

    return Raw(
      (alias: string) => {
        return `(${alias} = ALL(:${rid}))`;
      },
      {
        [rid]: values,
      },
    );
  }

  public static any(
    values: Array<string | ObjectID | number>,
  ): FindWhereProperty<any> {
    return this.in(values); // any and in are the same
  }

  /**
   * Returns a filter that matches owner rows that are linked to *none* of the
   * provided related entity ids through a many-to-many join table. The
   * returned FindOperator is intended to be applied to the primary id column
   * of the owner entity.
   */
  public static noneEntitiesInManyToMany(data: {
    values: Array<string | ObjectID>;
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
    /*
     * The related table, when a link to a deleted row of it should not
     * count - the exact complement of anyOfEntitiesInManyToMany given the
     * same table (LinkedTo's NoneOf, #11073).
     */
    relatedTable?: ManyToManyRelatedTable | null | undefined;
  }): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = TRUE`;
      }, {});
    }

    const valuesRid: string = nextQueryParameterName();

    const joinTable: string = data.joinTableName.replace(/"/g, '""');
    const ownerCol: string = data.ownerColumnName.replace(/"/g, '""');
    const relationCol: string = data.relationColumnName.replace(/"/g, '""');

    // The related rows named, those not deleted when they can be.
    let relatedIds: string = `:...${valuesRid}`;

    if (data.relatedTable?.deleteDateColumnName) {
      const relatedTable: string = QueryHelper.escapeIdentifier(
        data.relatedTable.tableName,
      );
      const relatedColumn: string = QueryHelper.escapeIdentifier(
        data.relatedTable.columnName,
      );
      const deleteDateColumn: string = QueryHelper.escapeIdentifier(
        data.relatedTable.deleteDateColumnName,
      );

      relatedIds = `SELECT "${relatedTable}"."${relatedColumn}" FROM "${relatedTable}" WHERE "${relatedTable}"."${relatedColumn}" IN (:...${valuesRid}) AND "${relatedTable}"."${deleteDateColumn}" IS NULL`;
    }

    return Raw(
      (alias: string) => {
        return `(${alias} NOT IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${relationCol}" IN (${relatedIds})))`;
      },
      {
        [valuesRid]: values,
      },
    );
  }

  /**
   * Applied to a record's foreign key to the record it belongs to (a note's
   * incidentId): matches records whose parent is linked to *none* of the
   * provided related entity ids through the parent's many-to-many join table
   * (the incident's labels), and records that belong to no parent at all.
   * An empty values array matches everything.
   */
  public static parentLinkedToNoneInManyToMany(data: {
    values: Array<string | ObjectID>;
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
  }): FindWhereProperty<any> {
    // One parent model: the same condition over a single join table.
    return QueryHelper.linkedToNoneInAnyManyToMany({
      values: data.values,
      joinTables: [
        {
          joinTableName: data.joinTableName,
          ownerColumnName: data.ownerColumnName,
          relationColumnName: data.relationColumnName,
        },
      ],
    });
  }

  /**
   * parentLinkedToNoneInManyToMany for a key that can name a record of any
   * of several models (an inventory item's resource id): matches records
   * whose key names no record linked, in any of the given join tables, to
   * one of the provided related entity ids (labels), and records whose key
   * is empty. One subquery over every join table. An empty values or join
   * table list matches everything.
   */
  public static linkedToNoneInAnyManyToMany(data: {
    values: Array<string | ObjectID>;
    joinTables: Array<{
      joinTableName: string;
      ownerColumnName: string;
      relationColumnName: string;
    }>;
  }): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    if (values.length === 0 || data.joinTables.length === 0) {
      return Raw(() => {
        return `TRUE = TRUE`;
      }, {});
    }

    const valuesRid: string = nextQueryParameterName();

    const linkedRecords: string = QueryHelper.getRecordsLinkedToAnySql(
      data.joinTables,
      valuesRid,
    );

    return Raw(
      (alias: string) => {
        return `(${alias} IS NULL OR ${alias} NOT IN (${linkedRecords}))`;
      },
      {
        [valuesRid]: values,
      },
    );
  }

  /**
   * A grant's condition on a record that carries no labels of its own, but
   * those of the records it names: applied to the record's primary id,
   * matches the records that name none of them at all - every one of `keys`
   * empty and no parent - and the records of which one key names, or one
   * parent is, a record linked to one of the provided related entity ids
   * (labels).
   *
   * `keys` are other columns of the same row, each naming a record of one
   * of several models (a note's incidentId, an inventory item's resource
   * id); `parents` are the records the row belongs to through a join table
   * (an announcement's status pages). They are written beside the id the
   * condition is applied to, as the id itself is written. An empty values
   * array matches only the records that name nothing (fail closed).
   */
  public static namesNothingOrOneLinkedToAny(
    data: LinkedToAnyData,
  ): FindWhereProperty<any> {
    return QueryHelper.linkedToAny(data, true);
  }

  /**
   * namesNothingOrOneLinkedToAny without the records that name nothing:
   * applied to a record's primary id, matches only the records of which one
   * key names, or one parent is, a record linked to one of the provided
   * related entity ids (a note whose incident carries one of the labels).
   * A record with every key empty and no parent, a key or parent whose
   * model has no join table, and an empty values array match nothing (fail
   * closed).
   */
  public static oneLinkedToAny(data: LinkedToAnyData): FindWhereProperty<any> {
    return QueryHelper.linkedToAny(data, false);
  }

  // The two operators above; `keepNamingNothing` adds the records that name nothing.
  private static linkedToAny(
    data: LinkedToAnyData,
    keepNamingNothing: boolean,
  ): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    const valuesRid: string = nextQueryParameterName();
    const quote: (identifier: string) => string = QueryHelper.escapeIdentifier;

    return Raw(
      (alias: string) => {
        const namesNothing: Array<string> = [];
        const linkedToValue: Array<string> = [];

        for (const key of data.keys) {
          const column: string = QueryHelper.getColumnBeside(
            alias,
            key.columnName,
          );

          namesNothing.push(`${column} IS NULL`);

          if (values.length > 0 && key.joinTables.length > 0) {
            linkedToValue.push(
              `${column} IN (${QueryHelper.getRecordsLinkedToAnySql(
                key.joinTables,
                valuesRid,
              )})`,
            );
          }
        }

        for (const parent of data.parents) {
          const parentJoinTable: string = quote(parent.parentJoinTableName);
          const parentOwnerCol: string = quote(parent.parentOwnerColumnName);
          const parentRelationCol: string = quote(
            parent.parentRelationColumnName,
          );
          const belongsToParent: string = `SELECT 1 FROM "${parentJoinTable}" WHERE "${parentJoinTable}"."${parentOwnerCol}" = ${alias}`;

          namesNothing.push(`NOT EXISTS (${belongsToParent})`);

          if (values.length > 0) {
            const joinTable: string = quote(parent.joinTableName);
            const ownerCol: string = quote(parent.ownerColumnName);
            const relationCol: string = quote(parent.relationColumnName);

            linkedToValue.push(
              `EXISTS (${belongsToParent} AND "${parentJoinTable}"."${parentRelationCol}" IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${relationCol}" IN (:...${valuesRid})))`,
            );
          }
        }

        const conditions: Array<string> = [
          ...(keepNamingNothing
            ? [
                namesNothing.length > 0
                  ? `(${namesNothing.join(" AND ")})`
                  : "TRUE",
              ]
            : []),
          ...linkedToValue,
        ];

        return conditions.length > 0
          ? `(${conditions.join(" OR ")})`
          : "(FALSE)";
      },
      values.length > 0 ? { [valuesRid]: values } : {},
    );
  }

  /**
   * Several conditions on a record, of which it meets at least one: applied
   * to the record's primary id, each condition is written on the id itself
   * or, with `columnName`, on another column of the same row (a note's
   * incidentId), as the grant conditions above write the keys beside the id.
   * For grants that each reach some records - the ones carrying a grant's
   * labels, the ones a grant's holder owns - whose records together are what
   * the caller reaches. Each condition is one this class builds (a Raw); an
   * empty list matches nothing (fail closed).
   */
  public static anyOfConditions(
    conditions: Array<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }>,
  ): FindWhereProperty<any> {
    const parameters: Dictionary<unknown> = {};
    const writers: Array<(alias: string) => string> = [];

    for (const each of conditions) {
      const getSql: (alias: string) => string = QueryHelper.getRawSql(
        each.condition,
      );

      Object.assign(
        parameters,
        (each.condition as unknown as FindOperator<unknown>)
          .objectLiteralParameters || {},
      );

      writers.push((alias: string): string => {
        return getSql(
          each.columnName
            ? QueryHelper.getColumnBeside(alias, each.columnName)
            : alias,
        );
      });
    }

    return Raw((alias: string) => {
      return writers.length > 0
        ? `(${writers
            .map((writer: (alias: string) => string): string => {
              return writer(alias);
            })
            .join(" OR ")})`
        : "(FALSE)";
    }, parameters);
  }

  /**
   * Several conditions on a record, all of which it meets: anyOfConditions'
   * counterpart, each condition written on the record's id or on another
   * column of the same row (`columnName`). For a block with labels on a
   * record with no labels of its own, which takes it away through any of
   * the records it names (ReadPermission.getBlockedLabelsCondition). An
   * empty list matches every record.
   */
  public static allOfConditions(
    conditions: Array<{
      columnName?: string | undefined;
      condition: FindWhereProperty<any>;
    }>,
  ): FindWhereProperty<any> {
    const parameters: Dictionary<unknown> = {};
    const writers: Array<(alias: string) => string> = [];

    for (const each of conditions) {
      const getSql: (alias: string) => string = QueryHelper.getRawSql(
        each.condition,
      );

      Object.assign(
        parameters,
        (each.condition as unknown as FindOperator<unknown>)
          .objectLiteralParameters || {},
      );

      writers.push((alias: string): string => {
        return getSql(
          each.columnName
            ? QueryHelper.getColumnBeside(alias, each.columnName)
            : alias,
        );
      });
    }

    return Raw((alias: string) => {
      return writers.length > 0
        ? `(${writers
            .map((writer: (alias: string) => string): string => {
              return writer(alias);
            })
            .join(" AND ")})`
        : "(TRUE)";
    }, parameters);
  }

  /**
   * Applied to a key naming a record of `tableName` (a security case note's
   * securityCaseId), matches the keys that name a record meeting
   * `condition` - one this class builds, written on that record's id, whose
   * other columns it reads beside the id - or, with no condition, any record
   * of the table. For the records a model is read through that are kept by
   * their own table's rule. An empty key matches nothing.
   */
  public static inRecordsWhere(data: {
    tableName: string;
    condition?: FindWhereProperty<any> | undefined;
  }): FindWhereProperty<any> {
    const table: string = QueryHelper.escapeIdentifier(data.tableName);
    // The record's own alias, so its columns are never read as the outer row's.
    const recordAlias: string = `record${nextQueryParameterName()}`;
    const getSql: ((alias: string) => string) | null = data.condition
      ? QueryHelper.getRawSql(data.condition)
      : null;

    return Raw(
      (alias: string) => {
        const kept: string = getSql
          ? ` WHERE ${getSql(`"${recordAlias}"."_id"`)}`
          : "";

        return `(${alias} IN (SELECT "${recordAlias}"."_id" FROM "${table}" "${recordAlias}"${kept}))`;
      },
      data.condition
        ? (data.condition as unknown as FindOperator<unknown>)
            .objectLiteralParameters || {}
        : {},
    );
  }

  /**
   * inRecordsWhere's counterpart: applied to a key naming a record of
   * `tableName`, matches the keys that name no record meeting `condition` -
   * an empty key among them, which names none. For the rows a read keeps
   * unless a record they name is one it leaves out (ReadAudiencePermission:
   * a monitor's status timeline is left out with a monitor set apart).
   * Written as NOT IN, so a key whose record is of another kind - a
   * telemetry row's resource id - matches as one naming none of these.
   */
  public static namesNoRecordWhere(data: {
    tableName: string;
    condition: FindWhereProperty<any>;
  }): FindWhereProperty<any> {
    const table: string = QueryHelper.escapeIdentifier(data.tableName);
    // The record's own alias, so its columns are never read as the outer row's.
    const recordAlias: string = `record${nextQueryParameterName()}`;
    const getSql: (alias: string) => string = QueryHelper.getRawSql(
      data.condition,
    );

    return Raw(
      (alias: string) => {
        return `(${alias} IS NULL OR ${alias} NOT IN (SELECT "${recordAlias}"."_id" FROM "${table}" "${recordAlias}" WHERE ${getSql(`"${recordAlias}"."_id"`)}))`;
      },
      (data.condition as unknown as FindOperator<unknown>)
        .objectLiteralParameters || {},
    );
  }

  /**
   * The records a condition this class writes does not match: for the
   * records a read leaves out, written from the ones it keeps
   * (ReadAudiencePermission.getSetApartCondition). The condition must be
   * one that is never NULL - each of this class's is TRUE or FALSE - so
   * that NOT of it is too.
   */
  public static notCondition(
    condition: FindWhereProperty<any>,
  ): FindWhereProperty<any> {
    const getSql: (alias: string) => string = QueryHelper.getRawSql(condition);

    return Raw(
      (alias: string) => {
        return `(NOT ${getSql(alias)})`;
      },
      (condition as unknown as FindOperator<unknown>).objectLiteralParameters ||
        {},
    );
  }

  /**
   * The records a condition this class writes is not true of: false, or
   * unknown - NULL, where it compares an empty column (`status = 'x'` of a
   * row with no status). For "none of these", which keeps the records whose
   * column is empty, as a list's "is not" does (FilterGroups' NoneOf,
   * #11211). notCondition's counterpart for a condition that can be NULL:
   * NOT of NULL is NULL, which drops the row.
   */
  public static isNotTrue(
    condition: FindWhereProperty<any>,
  ): FindWhereProperty<any> {
    const getSql: (alias: string) => string = QueryHelper.getRawSql(condition);

    return Raw(
      (alias: string) => {
        return `(${getSql(alias)} IS NOT TRUE)`;
      },
      (condition as unknown as FindOperator<unknown>).objectLiteralParameters ||
        {},
    );
  }

  /**
   * THE RECORDS A LINK TABLE LINKS TO ONE OF `values` (LinkedTo, #11211).
   * Applied to the record's primary id: the ids a row of `tableName` names
   * in `recordColumnName` beside one of `values` in `linkedColumnName` - a
   * team, through a TeamMember row naming one of the people picked. A link
   * row marked deleted links nothing. With `isNoneOf`, the records no such
   * row names, those with no link rows at all among them.
   *
   * One uncorrelated subquery, through the link table's index on the
   * linked column: it reads the same in a SELECT, an UPDATE and a DELETE,
   * and joins nothing into the read. A link row naming no record is left
   * out of it, so NOT IN is never asked about an empty id. No values link
   * nothing: no record, or (isNoneOf) every record.
   */
  public static linkedThroughTable(data: {
    values: Array<string | ObjectID>;
    tableName: string;
    recordColumnName: string;
    linkedColumnName: string;
    deleteDateColumnName?: string | null | undefined;
    isNoneOf?: boolean | undefined;
  }): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID): string => {
        return value.toString();
      },
    );

    if (values.length === 0) {
      return Raw(() => {
        return data.isNoneOf ? `TRUE = TRUE` : `TRUE = FALSE`;
      }, {});
    }

    const valuesRid: string = nextQueryParameterName();
    const table: string = QueryHelper.escapeIdentifier(data.tableName);
    // The link table's own alias, so its columns are never read as the outer row's.
    const linkAlias: string = `link${nextQueryParameterName()}`;
    const recordColumn: string = QueryHelper.escapeIdentifier(
      data.recordColumnName,
    );
    const linkedColumn: string = QueryHelper.escapeIdentifier(
      data.linkedColumnName,
    );
    const notDeleted: string = data.deleteDateColumnName
      ? ` AND "${linkAlias}"."${QueryHelper.escapeIdentifier(
          data.deleteDateColumnName,
        )}" IS NULL`
      : "";

    return Raw(
      (alias: string) => {
        return `(${alias} ${data.isNoneOf ? "NOT IN" : "IN"} (SELECT "${linkAlias}"."${recordColumn}" FROM "${table}" "${linkAlias}" WHERE "${linkAlias}"."${linkedColumn}" IN (:...${valuesRid}) AND "${linkAlias}"."${recordColumn}" IS NOT NULL${notDeleted}))`;
      },
      {
        [valuesRid]: values,
      },
    );
  }

  /**
   * A flag that is off: FALSE, or never set. For a record kept unless it is
   * marked - an incident that is not private (ReadAudiencePermission) - as
   * a condition other conditions of this class can hold.
   */
  public static isFalseOrNull(): FindWhereProperty<any> {
    return Raw((alias: string) => {
      return `(${alias} IS NULL OR ${alias} = FALSE)`;
    }, {});
  }

  /**
   * A boolean column that is explicitly FALSE (excludes NULL).
   */
  public static isFalse(): FindWhereProperty<any> {
    return Raw((alias: string) => {
      return `(${alias} = FALSE)`;
    }, {});
  }

  /*
   * The SQL a condition this class builds writes for a column (a Raw's
   * generator). Any other condition cannot be written inside another one,
   * and is refused rather than dropped.
   */
  private static getRawSql(
    condition: FindWhereProperty<any>,
  ): (alias: string) => string {
    const operator: FindOperator<unknown> =
      condition as unknown as FindOperator<unknown>;
    const getSql: unknown =
      operator instanceof FindOperator && operator.type === "raw"
        ? operator.getSql
        : undefined;

    if (typeof getSql !== "function") {
      throw new BadDataException(
        "Only a condition QueryHelper writes as SQL can be held with others.",
      );
    }

    return getSql as (alias: string) => string;
  }

  // An identifier's characters as they are written between double quotes.
  private static escapeIdentifier(identifier: string): string {
    return identifier.replace(/"/g, '""');
  }

  /*
   * The ids of the records linked, in any of `joinTables`, to one of the
   * values bound as `valuesRid`: one subquery over every join table.
   */
  private static getRecordsLinkedToAnySql(
    joinTables: Array<{
      joinTableName: string;
      ownerColumnName: string;
      relationColumnName: string;
    }>,
    valuesRid: string,
  ): string {
    return joinTables
      .map(
        (joinTableData: {
          joinTableName: string;
          ownerColumnName: string;
          relationColumnName: string;
        }): string => {
          const joinTable: string = QueryHelper.escapeIdentifier(
            joinTableData.joinTableName,
          );
          const ownerCol: string = QueryHelper.escapeIdentifier(
            joinTableData.ownerColumnName,
          );
          const relationCol: string = QueryHelper.escapeIdentifier(
            joinTableData.relationColumnName,
          );

          return `SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${relationCol}" IN (:...${valuesRid})`;
        },
      )
      .join(" UNION ALL ");
  }

  /*
   * Another column of the row whose column `alias` is, quoted. SELECT
   * builders hand Raw `Alias.property`, and quote it afterwards only where
   * the whole token is `Alias.<known property>`, so the qualifier is quoted
   * here (as booleanForCriteriaBackedRule does); UPDATE and DELETE builders
   * hand the bare property name, and the column stays bare and quoted.
   */
  private static getColumnBeside(alias: string, columnName: string): string {
    const separatorIndex: number = alias.lastIndexOf(".");
    const qualifier: string =
      separatorIndex >= 0
        ? `${QueryHelper.quoteIdentifier(alias.slice(0, separatorIndex))}.`
        : "";

    return `${qualifier}"${QueryHelper.escapeIdentifier(columnName)}"`;
  }

  /**
   * Applied to a record's primary id when it belongs to several parents
   * through a many-to-many join table (an announcement on status pages):
   * matches records linked to *no* parent that is itself linked to any of
   * the provided related entity ids (the status pages' labels). An empty
   * values array matches everything.
   */
  public static noParentLinkedToAnyInManyToMany(data: {
    values: Array<string | ObjectID>;
    // The record -> parent join table.
    parentJoinTableName: string;
    parentOwnerColumnName: string;
    parentRelationColumnName: string;
    // The parent -> related entity join table.
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
  }): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    if (values.length === 0) {
      return Raw(() => {
        return `TRUE = TRUE`;
      }, {});
    }

    const valuesRid: string = nextQueryParameterName();

    const quote: (identifier: string) => string = (
      identifier: string,
    ): string => {
      return identifier.replace(/"/g, '""');
    };

    const parentJoinTable: string = quote(data.parentJoinTableName);
    const parentOwnerCol: string = quote(data.parentOwnerColumnName);
    const parentRelationCol: string = quote(data.parentRelationColumnName);
    const joinTable: string = quote(data.joinTableName);
    const ownerCol: string = quote(data.ownerColumnName);
    const relationCol: string = quote(data.relationColumnName);

    return Raw(
      (alias: string) => {
        return `(${alias} NOT IN (SELECT "${parentJoinTable}"."${parentOwnerCol}" FROM "${parentJoinTable}" WHERE "${parentJoinTable}"."${parentRelationCol}" IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${relationCol}" IN (:...${valuesRid}))))`;
      },
      {
        [valuesRid]: values,
      },
    );
  }

  /**
   * Returns a filter that matches owner rows that are linked to *any* of the
   * provided related entity ids through a many-to-many join table. The
   * returned FindOperator is intended to be applied to the primary id column
   * of the owner entity. An empty values array matches nothing (fail closed).
   *
   * With `relatedTable` - the table the join table links to, with the
   * column that marks its rows deleted - a link counts only to a related row
   * that is there and not deleted: the records a filter through the
   * relation itself matches (`labels: { _id: In(...) }` joins only labels
   * not marked deleted), with no join in the read. The subquery is
   * uncorrelated, so it reads the same in a SELECT, an UPDATE and a DELETE.
   */
  public static anyOfEntitiesInManyToMany(data: {
    values: Array<string | ObjectID>;
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
    relatedTable?: ManyToManyRelatedTable | null | undefined;
  }): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = FALSE`;
      }, {});
    }

    const valuesRid: string = nextQueryParameterName();

    const joinTable: string = data.joinTableName.replace(/"/g, '""');
    const ownerCol: string = data.ownerColumnName.replace(/"/g, '""');
    const relationCol: string = data.relationColumnName.replace(/"/g, '""');

    // The related rows named, those not deleted when they can be.
    let relatedIds: string = `:...${valuesRid}`;

    if (data.relatedTable?.deleteDateColumnName) {
      const relatedTable: string = QueryHelper.escapeIdentifier(
        data.relatedTable.tableName,
      );
      const relatedColumn: string = QueryHelper.escapeIdentifier(
        data.relatedTable.columnName,
      );
      const deleteDateColumn: string = QueryHelper.escapeIdentifier(
        data.relatedTable.deleteDateColumnName,
      );

      relatedIds = `SELECT "${relatedTable}"."${relatedColumn}" FROM "${relatedTable}" WHERE "${relatedTable}"."${relatedColumn}" IN (:...${valuesRid}) AND "${relatedTable}"."${deleteDateColumn}" IS NULL`;
    }

    return Raw(
      (alias: string) => {
        return `(${alias} IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${relationCol}" IN (${relatedIds})))`;
      },
      {
        [valuesRid]: values,
      },
    );
  }

  /**
   * WHO OWNS A RECORD (OwnedBy), applied to the record's primary id: the
   * records one of the people (`userIds`, in `userTable`) or teams
   * (`teamIds`, in `teamTable`) owns, those none of them owns, those someone
   * owns, or those nobody owns.
   *
   * The positive matches are one uncorrelated subquery,
   *
   *   _id IN (SELECT "monitorId" FROM "MonitorOwnerUser" WHERE "userId" IN (...)
   *     UNION ALL SELECT "monitorId" FROM "MonitorOwnerTeam" WHERE "teamId" IN (...))
   *
   * which Postgres answers as a semi-join: from the owners' side through the
   * owner tables' index on userId / teamId, or from the records' side through
   * their index on the record's id, whichever is cheaper. The negative ones
   * are a NOT EXISTS per owner table, correlated with the record's id - an
   * anti-join through that same index. A NOT IN would hash every id the
   * owners hold, and rescan them for every record once they outgrow the
   * planner's memory. An UPDATE or a DELETE statement names the record's id
   * bare, where a correlated subquery would read the owner table's own _id,
   * so there the negative ones are NOT IN after all. Owner rows marked
   * deleted are no owners.
   */
  public static ownedBy(data: {
    match: OwnedByMatch;
    userIds: Array<string | ObjectID>;
    teamIds: Array<string | ObjectID>;
    userTable: OwnerTableColumns;
    teamTable: OwnerTableColumns;
  }): FindWhereProperty<any> {
    interface OwnerBranch {
      table: OwnerTableColumns;
      // The parameter holding the owners named; null reads every owner.
      valuesRid: string | null;
    }

    const namesOwners: boolean =
      data.match === OwnedByMatch.AnyOf || data.match === OwnedByMatch.NoneOf;
    const isPositive: boolean =
      data.match === OwnedByMatch.AnyOf || data.match === OwnedByMatch.AnyOwner;

    const parameters: Dictionary<Array<string>> = {};
    const branches: Array<OwnerBranch> = [];

    const tables: Array<[OwnerTableColumns, Array<string | ObjectID>]> = [
      [data.userTable, data.userIds],
      [data.teamTable, data.teamIds],
    ];

    for (const [table, ids] of tables) {
      if (!namesOwners) {
        branches.push({ table: table, valuesRid: null });
        continue;
      }

      if (ids.length === 0) {
        continue;
      }

      const valuesRid: string = nextQueryParameterName();

      parameters[valuesRid] = ids.map((id: string | ObjectID): string => {
        return id.toString();
      });

      branches.push({ table: table, valuesRid: valuesRid });
    }

    const quote: (identifier: string) => string = QueryHelper.escapeIdentifier;

    // The owner rows of one table that are the owners asked about.
    const getOwnerRowsWhere: (branch: OwnerBranch) => string = (
      branch: OwnerBranch,
    ): string => {
      const table: string = quote(branch.table.tableName);
      const ownerColumn: string = quote(branch.table.ownerColumnName);
      const ownersNamed: string = branch.valuesRid
        ? `"${table}"."${ownerColumn}" IN (:...${branch.valuesRid}) AND `
        : "";

      return `${ownersNamed}"${table}"."deletedAt" IS NULL`;
    };

    return Raw((alias: string) => {
      if (branches.length === 0) {
        /*
         * Nobody named - the teams of a person in no team (OwnedBy.myTeams);
         * OwnedBy refuses any other filter that names nobody: no record, or
         * every record.
         */
        return isPositive ? "(FALSE)" : "(TRUE)";
      }

      // The ids of the records the owners asked about own, per owner table.
      const ownedIds: Array<string> = branches.map(
        (branch: OwnerBranch): string => {
          const table: string = quote(branch.table.tableName);
          const resourceColumn: string = quote(branch.table.resourceColumnName);

          return `SELECT "${table}"."${resourceColumn}" FROM "${table}" WHERE "${table}"."${resourceColumn}" IS NOT NULL AND ${getOwnerRowsWhere(branch)}`;
        },
      );

      if (isPositive) {
        return `(${alias} IN (${ownedIds.join(" UNION ALL ")}))`;
      }

      // A SELECT names the record's id with its table; UPDATE and DELETE bare.
      if (!alias.includes(".")) {
        return `(${ownedIds
          .map((subquery: string): string => {
            return `${alias} NOT IN (${subquery})`;
          })
          .join(" AND ")})`;
      }

      return `(${branches
        .map((branch: OwnerBranch): string => {
          const table: string = quote(branch.table.tableName);
          const resourceColumn: string = quote(branch.table.resourceColumnName);

          return `NOT EXISTS (SELECT 1 FROM "${table}" WHERE "${table}"."${resourceColumn}" = ${alias} AND ${getOwnerRowsWhere(branch)})`;
        })
        .join(" AND ")})`;
    }, parameters);
  }

  /**
   * THE RECORDS THE OWNED SCOPE REACHES, AS ONE SELECT OF THEIR IDS (#12191):
   * of each kind in `kinds`, the records `userId` owns (the kind's user
   * table) and the ones one of `teamIds` owns (its team table) - by owner
   * rows of `projectId` alone when it is given, never by one marked deleted
   * or naming no record - each owner table read once, joined by UNION ALL.
   *
   * A query the Owned scope narrows keeps to the records whose id it
   * selects, in the query's own statement (inOwnedRecords,
   * linkedToOwnedRecords): Postgres finds who owns what through the owner
   * tables' indexes on userId and teamId. The ids used to be read first, by
   * two reads of every kind, and sent back as a list of up to 10,000 each,
   * the rest left out. Null when it would read no table: no kind, or neither
   * a person nor a team named.
   */
  public static getOwnedRecordIdsSelect(data: {
    kinds: ReadonlyArray<OwnerTablesOfKindColumns>;
    userId?: ObjectID | string | null | undefined;
    teamIds: ReadonlyArray<ObjectID | string>;
    projectId?: ObjectID | string | null | undefined;
  }): OwnedRecordIdsSelect | null {
    const userId: string = data.userId ? data.userId.toString() : "";
    const teamIds: Array<string> = data.teamIds.map(
      (teamId: ObjectID | string): string => {
        return teamId.toString();
      },
    );
    const projectId: string = data.projectId ? data.projectId.toString() : "";

    if (data.kinds.length === 0 || (!userId && teamIds.length === 0)) {
      return null;
    }

    const parameters: Dictionary<unknown> = {};
    const userRid: string | null = userId ? nextQueryParameterName() : null;
    const teamsRid: string | null =
      teamIds.length > 0 ? nextQueryParameterName() : null;
    const projectRid: string | null = projectId
      ? nextQueryParameterName()
      : null;

    if (userRid) {
      parameters[userRid] = userId;
    }

    if (teamsRid) {
      parameters[teamsRid] = teamIds;
    }

    if (projectRid) {
      parameters[projectRid] = projectId;
    }

    const quote: (identifier: string) => string = QueryHelper.escapeIdentifier;

    // The records of one owner table its owners asked about own.
    const getSelect: (table: OwnerTableColumns, owners: string) => string = (
      table: OwnerTableColumns,
      owners: string,
    ): string => {
      const tableName: string = quote(table.tableName);
      const resourceColumn: string = quote(table.resourceColumnName);
      const ownerColumn: string = quote(table.ownerColumnName);
      const inProject: string = projectRid
        ? ` AND "${tableName}"."projectId" = :${projectRid}`
        : "";

      return `SELECT "${tableName}"."${resourceColumn}" FROM "${tableName}" WHERE "${tableName}"."${ownerColumn}" ${owners}${inProject} AND "${tableName}"."deletedAt" IS NULL AND "${tableName}"."${resourceColumn}" IS NOT NULL`;
    };

    const selects: Array<string> = [];

    for (const kind of data.kinds) {
      if (userRid) {
        selects.push(getSelect(kind.userTable, `= :${userRid}`));
      }

      if (teamsRid) {
        selects.push(getSelect(kind.teamTable, `IN (:...${teamsRid})`));
      }
    }

    return { sql: selects.join(" UNION ALL "), parameters: parameters };
  }

  /**
   * Applied to a column naming records - a record's id, or the key naming
   * its parent: the rows whose column names one of the records `owned`
   * selects (getOwnedRecordIdsSelect), one of `alsoIds`, or - with `orNull`
   * - none at all. With nothing selected, the rows of `alsoIds` (and the
   * empty ones): QueryHelper.any's and inOrNull's conditions on them. An
   * uncorrelated subquery, so it reads the same in a SELECT, an UPDATE and a
   * DELETE.
   */
  public static inOwnedRecords(data: {
    owned: OwnedRecordIdsSelect | null;
    alsoIds?: ReadonlyArray<ObjectID | string> | undefined;
    orNull?: boolean | undefined;
  }): FindWhereProperty<any> {
    const alsoIds: Array<string> = (data.alsoIds || []).map(
      (id: ObjectID | string): string => {
        return id.toString();
      },
    );

    if (!data.owned) {
      return data.orNull
        ? QueryHelper.inOrNull(alsoIds)
        : QueryHelper.any(alsoIds);
    }

    const owned: OwnedRecordIdsSelect = data.owned;
    const parameters: Dictionary<unknown> = { ...owned.parameters };
    const alsoRid: string | null =
      alsoIds.length > 0 ? nextQueryParameterName() : null;

    if (alsoRid) {
      parameters[alsoRid] = alsoIds;
    }

    return Raw((alias: string): string => {
      const matches: Array<string> = [`${alias} IN (${owned.sql})`];

      if (alsoRid) {
        matches.push(`${alias} IN (:...${alsoRid})`);
      }

      if (data.orNull) {
        matches.push(`${alias} IS NULL`);
      }

      return `(${matches.join(" OR ")})`;
    }, parameters);
  }

  /**
   * Applied to a record's primary id when it belongs to its parents through
   * a many-to-many join table: the records linked to at least one of the
   * parents `owned` selects (getOwnedRecordIdsSelect) - what
   * anyOfEntitiesInManyToMany matches given their ids. Nothing selected
   * matches no record.
   */
  public static linkedToOwnedRecords(data: {
    owned: OwnedRecordIdsSelect | null;
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
  }): FindWhereProperty<any> {
    if (!data.owned) {
      return QueryHelper.any([]);
    }

    const owned: OwnedRecordIdsSelect = data.owned;
    const joinTable: string = QueryHelper.escapeIdentifier(data.joinTableName);
    const ownerColumn: string = QueryHelper.escapeIdentifier(
      data.ownerColumnName,
    );
    const relationColumn: string = QueryHelper.escapeIdentifier(
      data.relationColumnName,
    );

    return Raw(
      (alias: string): string => {
        return `(${alias} IN (SELECT "${joinTable}"."${ownerColumn}" FROM "${joinTable}" WHERE "${joinTable}"."${relationColumn}" IN (${owned.sql})))`;
      },
      { ...owned.parameters },
    );
  }

  /**
   * Matches owner rows that have no rows in the join table — i.e. the
   * many-to-many collection is empty. Apply to the owner's primary id column.
   */
  public static noEntitiesInManyToMany(data: {
    joinTableName: string;
    ownerColumnName: string;
  }): FindWhereProperty<any> {
    const joinTable: string = data.joinTableName.replace(/"/g, '""');
    const ownerCol: string = data.ownerColumnName.replace(/"/g, '""');

    return Raw((alias: string) => {
      return `(${alias} NOT IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${ownerCol}" IS NOT NULL))`;
    }, {});
  }

  /**
   * Matches owner rows that have at least one row in the join table — i.e.
   * the many-to-many collection has at least one entry. Apply to the
   * owner's primary id column.
   */
  public static anyEntitiesInManyToMany(data: {
    joinTableName: string;
    ownerColumnName: string;
  }): FindWhereProperty<any> {
    const joinTable: string = data.joinTableName.replace(/"/g, '""');
    const ownerCol: string = data.ownerColumnName.replace(/"/g, '""');

    return Raw((alias: string) => {
      return `(${alias} IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${ownerCol}" IS NOT NULL))`;
    }, {});
  }

  /**
   * Returns a filter that matches owner rows that are linked to *all* of the
   * provided related entity ids through a many-to-many join table. The
   * returned FindOperator is intended to be applied to the primary id column
   * of the owner entity.
   */
  public static allEntitiesInManyToMany(data: {
    values: Array<string | ObjectID>;
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
  }): FindWhereProperty<any> {
    const values: Array<string> = data.values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = FALSE`;
      }, {});
    }

    const valuesRid: string = nextQueryParameterName();
    const countRid: string = nextQueryParameterName();

    // Escape identifiers so they can safely be embedded in the SQL string.
    const joinTable: string = data.joinTableName.replace(/"/g, '""');
    const ownerCol: string = data.ownerColumnName.replace(/"/g, '""');
    const relationCol: string = data.relationColumnName.replace(/"/g, '""');

    return Raw(
      (alias: string) => {
        return `(${alias} IN (SELECT "${joinTable}"."${ownerCol}" FROM "${joinTable}" WHERE "${joinTable}"."${relationCol}" IN (:...${valuesRid}) GROUP BY "${joinTable}"."${ownerCol}" HAVING COUNT(DISTINCT "${joinTable}"."${relationCol}") >= :${countRid}))`;
      },
      {
        [valuesRid]: values,
        [countRid]: values.length,
      },
    );
  }

  private static in(
    values: Array<string | ObjectID | number>,
  ): FindWhereProperty<any> {
    values = values.map((value: string | ObjectID | number) => {
      return value.toString();
    });
    const rid: string = nextQueryParameterName();

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = FALSE`; // this will always return false
      }, {});
    }

    return Raw(
      (alias: string) => {
        return `(${alias} IN (:...${rid}))`;
      },
      {
        [rid]: values,
      },
    );
  }

  public static notIn(
    values: Array<string | ObjectID>,
  ): FindWhereProperty<any> {
    values = values.map((value: string | ObjectID) => {
      return value.toString();
    });
    const rid: string = nextQueryParameterName();

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = TRUE`; // this will always return true
      }, {});
    }

    return Raw(
      (alias: string) => {
        return `(${alias} NOT IN (:...${rid}))`;
      },
      {
        [rid]: values,
      },
    );
  }

  /*
   * Matches rows whose column holds one of `values`, or nothing at all. An
   * empty `values` matches only the rows whose column is empty.
   */
  public static inOrNull(
    values: Array<string | ObjectID>,
  ): FindWhereProperty<any> {
    const stringValues: Array<string> = values.map(
      (value: string | ObjectID) => {
        return value.toString();
      },
    );

    if (stringValues.length === 0) {
      return Raw((alias: string) => {
        return `(${alias} IS NULL)`;
      }, {});
    }

    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        return `(${alias} IN (:...${rid}) OR ${alias} IS NULL)`;
      },
      {
        [rid]: stringValues,
      },
    );
  }

  /*
   * Matches rows whose id column (a uuid) holds one of `ids`, sent as ONE
   * array parameter: `= ANY(CAST(:ids AS uuid[]))`. `IN (:...ids)` (in,
   * inOrNull) spends a bind value on every id, and Postgres takes at most
   * 65,535 in one statement, so a list of every repository a person may read
   * - however many a project has - is sent this way (#10764). With
   * `orNull`, rows whose column is empty match too. Empty `ids` match no
   * row - or, with `orNull`, only the empty ones.
   */
  public static anyOfIds(
    ids: Array<string | ObjectID>,
    options?: { orNull?: boolean | undefined },
  ): FindWhereProperty<any> {
    const values: Array<string> = ids.map((id: string | ObjectID): string => {
      return id.toString();
    });
    const orNull: boolean = Boolean(options?.orNull);

    if (values.length === 0) {
      return Raw((alias: string) => {
        return orNull ? `(${alias} IS NULL)` : `TRUE = FALSE`;
      }, {});
    }

    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        const any: string = `${alias} = ANY(CAST(:${rid} AS uuid[]))`;

        return orNull ? `(${any} OR ${alias} IS NULL)` : `(${any})`;
      },
      {
        [rid]: values,
      },
    );
  }

  public static notInOrNull(
    values: Array<string | ObjectID>,
  ): FindWhereProperty<any> {
    values = values.map((value: string | ObjectID) => {
      return value.toString();
    });
    const rid: string = nextQueryParameterName();

    if (!values || values.length === 0) {
      return Raw(() => {
        return `TRUE = TRUE`; // this will always return true
      }, {});
    }

    return Raw(
      (alias: string) => {
        return `(${alias} NOT IN (:...${rid}) or ${alias} IS NULL)`;
      },
      {
        [rid]: values,
      },
    );
  }

  public static inRelationArray(
    values: Array<BaseModel | ObjectID>,
  ): Array<any> {
    return values.map((item: BaseModel | ObjectID) => {
      if (item instanceof ObjectID) {
        return item;
      }

      return item.id!;
    });
  }

  public static equalTo(value: string): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} = :${rid})`;
      },
      {
        [rid]: value.toString(),
      },
    );
  }

  public static greaterThanEqualTo<T extends number | Date>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} >= :${rid})`;
      },
      {
        [rid]: value,
      },
    ) as FindWhereProperty<any>;
  }

  public static greaterThanEqualToOrNull<T extends number | Date>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} >= :${rid} or ${alias} IS NULL)`;
      },
      {
        [rid]: value,
      },
    ) as FindWhereProperty<any>;
  }

  public static lessThanEqualTo<T extends number | Date>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} <= :${rid})`;
      },
      {
        [rid]: value,
      },
    ) as FindWhereProperty<any>;
  }

  public static lessThanOrNull<T extends number | Date>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} < :${rid} or ${alias} IS NULL)`;
      },
      {
        [rid]: value,
      },
    ) as FindWhereProperty<any>;
  }

  public static lessThanEqualToOrNull<T extends number | Date>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} <= :${rid} or ${alias} IS NULL)`;
      },
      {
        [rid]: value,
      },
    ) as FindWhereProperty<any>;
  }

  // A text too: a key read past in its index's order, as a keyset page is.
  public static greaterThan<T extends number | Date | ObjectID | string>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} > :${rid})`;
      },
      {
        [rid]: value instanceof ObjectID ? value.toString() : value,
      },
    ) as FindWhereProperty<any>;
  }

  /**
   * The column's value is above another column of the same row times a
   * factor: a host's 15-minute load above twice its cores is
   * `latestLoadAverage15m: greaterThanOtherColumnTimes({ columnName:
   * "cpuCores", factor: 2 })`. The factor is bound, never written into the
   * SQL; the other column is named the way TypeORM names the row's own (see
   * getColumnBeside). A row where either column is null does not match.
   */
  public static greaterThanOtherColumnTimes(data: {
    columnName: string;
    factor: number;
  }): FindWhereProperty<any> {
    if (!Number.isFinite(data.factor)) {
      throw new BadDataException("The factor must be a finite number.");
    }
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} > :${rid} * ${QueryHelper.getColumnBeside(alias, data.columnName)})`;
      },
      {
        [rid]: data.factor,
      },
    ) as FindWhereProperty<any>;
  }

  public static greaterThanOrNull<T extends number | Date>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} > :${rid} or ${alias} IS NULL)`;
      },
      {
        [rid]: value,
      },
    ) as FindWhereProperty<any>;
  }

  /*
   * From `startValue` to `endValue`, both held - or the start only, for a
   * range that leaves out its end (InBetween.includesEnd): a telemetry
   * check's window, which a record stamped on its end is not in (#11334).
   */
  public static inBetween<T extends number | Date>(
    startValue: T,
    endValue: T,
    options?: { includesEnd?: boolean | undefined },
  ): FindWhereProperty<any> {
    const rid1: string = nextQueryParameterName();
    const rid2: string = nextQueryParameterName();
    const endOperator: string = options?.includesEnd === false ? "<" : "<=";
    return Raw(
      (alias: string) => {
        return `(${alias} >= :${rid1} and ${alias} ${endOperator} :${rid2})`;
      },
      {
        [rid1]: startValue,
        [rid2]: endValue,
      },
    ) as FindWhereProperty<any>;
  }

  public static inBetweenOrNull<T extends number | Date>(
    startValue: T,
    endValue: T,
  ): FindWhereProperty<any> {
    const rid1: string = nextQueryParameterName();
    const rid2: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(((${alias} >= :${rid1} and ${alias} <= :${rid2})) or (${alias} IS NULL))`;
      },
      {
        [rid1]: startValue,
        [rid2]: endValue,
      },
    ) as FindWhereProperty<any>;
  }

  public static notInBetween<T extends number | Date>(
    startValue: T,
    endValue: T,
  ): FindWhereProperty<any> {
    const rid1: string = nextQueryParameterName();
    const rid2: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} < :${rid1} or ${alias} > :${rid2})`;
      },
      {
        [rid1]: startValue,
        [rid2]: endValue,
      },
    ) as FindWhereProperty<any>;
  }

  /**
   * Filter on the keys of a jsonb column — `customFields` above all, whose
   * keys are the names a project gave its custom fields.
   *
   * The per-key predicates (equality, "is any of", contains, numeric
   * comparison, is-empty, and their negations) live in JSONColumnQuery. Two
   * things this used to get wrong and no longer does: the key was spliced
   * straight into the SQL string, and every value was compared with `=`, so an
   * operator such as `Includes` reached Postgres stringified.
   */
  public static queryJson(value: JSONObject): FindWhereProperty<any> {
    if (value instanceof FindOperator) {
      return value;
    }

    const jsonQuery: JSONColumnQuery = buildJSONColumnQuery({
      value: value as JSONObject,
    });

    return Raw((alias: string) => {
      /*
       * alias is table name + column name like tableName.columnName
       * we need to convert this to "tableName"."columnName"
       */

      const columnReference: string = alias
        .split(".")
        .map((item: string) => {
          return `"${item}"`;
        })
        .join(".");

      return jsonQuery.toSql(columnReference);
    }, jsonQuery.parameters);
  }

  /**
   * Matches a jsonb document whose named array contains an object with a
   * particular discriminator and whose second named property contains any of
   * the supplied values.
   *
   * For example, rule criteria store filters as:
   * `{ filters: [{ field: "monitorLabels", value: ["label-id"] }] }`.
   * Keeping every key, discriminator, and value in the parameter bag makes
   * this helper safe for other jsonb documents too. The CASE expressions make
   * malformed legacy json harmless instead of letting
   * `jsonb_array_elements*` abort the entire query.
   */
  public static jsonArrayObjectsContainAnyArrayValue(data: {
    arrayKey: string;
    discriminatorKey: string;
    discriminatorValue: string;
    valueArrayKey: string;
    values: Array<string | ObjectID>;
  }): FindWhereProperty<any> {
    const values: Array<string> = Array.from(
      new Set(
        data.values.map((value: string | ObjectID): string => {
          return value.toString();
        }),
      ),
    );

    if (values.length === 0) {
      return Raw(() => {
        return "TRUE = FALSE";
      }, {});
    }

    if (values.length > LIMIT_MAX) {
      throw new Error(
        `JSON array value filters cannot bind more than ${LIMIT_MAX} unique values.`,
      );
    }

    const arrayKeyParameter: string = nextQueryParameterName();
    const discriminatorKeyParameter: string = nextQueryParameterName();
    const discriminatorValueParameter: string = nextQueryParameterName();
    const valueArrayKeyParameter: string = nextQueryParameterName();
    const valuesParameter: string = nextQueryParameterName();

    return Raw(
      (alias: string): string => {
        return `(EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(${alias} -> :${arrayKeyParameter}) = 'array' THEN ${alias} -> :${arrayKeyParameter} ELSE '[]'::jsonb END) AS json_array_item(item) WHERE json_array_item.item ->> :${discriminatorKeyParameter} = :${discriminatorValueParameter} AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(CASE WHEN jsonb_typeof(json_array_item.item -> :${valueArrayKeyParameter}) = 'array' THEN json_array_item.item -> :${valueArrayKeyParameter} ELSE '[]'::jsonb END) AS json_array_value(value) WHERE json_array_value.value = ANY(CAST(:${valuesParameter} AS text[])))))`;
      },
      {
        [arrayKeyParameter]: data.arrayKey,
        [discriminatorKeyParameter]: data.discriminatorKey,
        [discriminatorValueParameter]: data.discriminatorValue,
        [valueArrayKeyParameter]: data.valueArrayKey,
        [valuesParameter]: values,
      },
    );
  }

  /**
   * Matches a jsonb column that contains `value` (Postgres `@>`). For an array
   * of objects, `[{ id: "C123" }]` matches any array holding an object whose
   * `id` is "C123", whatever its other keys. The value travels as a bound
   * parameter, never as SQL.
   */
  public static jsonContains(
    value: JSONObject | Array<JSONObject>,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        return `(${alias} @> CAST(:${rid} AS JSONB))`;
      },
      {
        [rid]: JSON.stringify(value),
      },
    ) as FindWhereProperty<any>;
  }

  public static lessThan<T extends number | Date | ObjectID>(
    value: T,
  ): FindWhereProperty<any> {
    const rid: string = nextQueryParameterName();
    return Raw(
      (alias: string) => {
        return `(${alias} < :${rid})`;
      },
      {
        [rid]: value instanceof ObjectID ? value.toString() : value,
      },
    ) as FindWhereProperty<any>;
  }
}
