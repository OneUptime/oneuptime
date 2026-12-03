import { jest } from "@jest/globals";
import CodeRepositoryMintedTokenService from "../../../../../Server/Services/CodeRepositoryMintedTokenService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import CodeRepositoryMintedToken from "../../../../../Models/DatabaseModels/CodeRepositoryMintedToken";
import { type FindOperator } from "../../../../../Server/Types/Database/QueryHelper";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../../Types/ObjectID";

/*
 * The rows CodeRepositoryMintedTokens keeps, held in memory for a test: the
 * service's create, findBy and updateOneById read and write them, matching
 * the queries the class makes (a run, a repository, not revoked yet, not
 * asked about again too soon - #12157) as Postgres would: in the order the
 * sweep asks for, oldest first, up to its limit. What the class writes on a
 * repository (its refusal, kept or cleared) is kept too.
 */

export interface RepositoryWrite {
  id: string;
  data: Record<string, unknown>;
}

export interface MintedTokenStore {
  rows: Array<CodeRepositoryMintedToken>;
  repositoryWrites: Array<RepositoryWrite>;
  // Every query updateBy was asked, for the refusals a new token clears.
  repositoryBulkWrites: Array<{
    query: Record<string, unknown>;
    data: Record<string, unknown>;
  }>;
  // Makes the next create fail, as a database that is down would.
  failNextCreate: () => void;
}

function sameId(a: unknown, b: unknown): boolean {
  return Boolean(a) && Boolean(b) && String(a) === String(b);
}

// The condition the sweep's retry rule is, as QueryHelper.lessThanEqualToOrNull writes it.
const RETRY_CONDITION: RegExp =
  /^\(column <= :[A-Za-z0-9_]+ or column IS NULL\)$/;

// The bound of a "(column <= :p or column IS NULL)" condition, or none.
function retryBoundOf(operator: unknown): Date | undefined {
  if (!operator) {
    return undefined;
  }

  const sql: string = (operator as FindOperator<Date>).getSql!("column");

  if (!RETRY_CONDITION.test(sql)) {
    throw new Error(`MintedTokenStore cannot read this condition: ${sql}`);
  }

  return Object.values(
    (operator as FindOperator<Date>).objectLiteralParameters || {},
  )[0] as Date;
}

export function mockMintedTokenStore(): MintedTokenStore {
  const rows: Array<CodeRepositoryMintedToken> = [];
  const repositoryWrites: Array<RepositoryWrite> = [];
  const repositoryBulkWrites: Array<{
    query: Record<string, unknown>;
    data: Record<string, unknown>;
  }> = [];
  let shouldFailCreate: boolean = false;

  jest
    .spyOn(CodeRepositoryMintedTokenService, "create")
    .mockImplementation((async (data: {
      data: CodeRepositoryMintedToken;
    }): Promise<CodeRepositoryMintedToken> => {
      if (shouldFailCreate) {
        shouldFailCreate = false;
        throw new Error("the database is down");
      }

      data.data.id = ObjectID.generate();
      data.data.createdAt = new Date();
      rows.push(data.data);
      return data.data;
    }) as never);

  jest
    .spyOn(CodeRepositoryMintedTokenService, "findBy")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
      sort?: Record<string, SortOrder> | undefined;
      limit?: number | undefined;
    }): Promise<Array<CodeRepositoryMintedToken>> => {
      const retryBefore: Date | undefined = retryBoundOf(
        data.query["revocationAttemptedAt"],
      );

      const found: Array<CodeRepositoryMintedToken> = rows.filter(
        (row: CodeRepositoryMintedToken): boolean => {
          if ("revokedAt" in data.query && row.revokedAt) {
            return false;
          }

          if (
            retryBefore &&
            row.revocationAttemptedAt &&
            new Date(row.revocationAttemptedAt).getTime() >
              retryBefore.getTime()
          ) {
            return false;
          }

          if (
            data.query["aiRunId"] &&
            !sameId(data.query["aiRunId"], row.aiRunId)
          ) {
            return false;
          }

          if (
            data.query["codeRepositoryId"] &&
            !sameId(data.query["codeRepositoryId"], row.codeRepositoryId)
          ) {
            return false;
          }

          return true;
        },
      );

      if (data.sort?.["createdAt"] === SortOrder.Ascending) {
        found.sort(
          (a: CodeRepositoryMintedToken, b: CodeRepositoryMintedToken) => {
            return (
              new Date(a.createdAt!).getTime() -
              new Date(b.createdAt!).getTime()
            );
          },
        );
      }

      return data.limit ? found.slice(0, data.limit) : found;
    }) as never);

  jest
    .spyOn(CodeRepositoryMintedTokenService, "updateOneById")
    .mockImplementation((async (data: {
      id: ObjectID;
      data: Record<string, unknown>;
    }): Promise<void> => {
      const row: CodeRepositoryMintedToken | undefined = rows.find(
        (candidate: CodeRepositoryMintedToken): boolean => {
          return sameId(candidate.id, data.id);
        },
      );

      if (row) {
        Object.assign(row, data.data);
      }
    }) as never);

  jest
    .spyOn(CodeRepositoryService, "updateOneById")
    .mockImplementation((async (data: {
      id: ObjectID;
      data: Record<string, unknown>;
    }): Promise<void> => {
      repositoryWrites.push({ id: data.id.toString(), data: data.data });
    }) as never);

  jest
    .spyOn(CodeRepositoryService, "updateBy")
    .mockImplementation((async (data: {
      query: Record<string, unknown>;
      data: Record<string, unknown>;
    }): Promise<number> => {
      repositoryBulkWrites.push({ query: data.query, data: data.data });
      return 1;
    }) as never);

  return {
    rows,
    repositoryWrites,
    repositoryBulkWrites,
    failNextCreate: (): void => {
      shouldFailCreate = true;
    },
  };
}
