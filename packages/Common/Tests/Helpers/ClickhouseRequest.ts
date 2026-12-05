import { toSearchParams } from "@clickhouse/client-common";
import { jest } from "@jest/globals";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsDatabaseService from "../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../Types/JSON";

/*
 * A READ AS THE CLICKHOUSE CLIENT SENDS IT (#12542).
 *
 * toClickhouseRequest: the search params the client writes a statement
 * into - its query, and each parameter as formatQueryParams formats it.
 * A value the client cannot write fails here as it fails in production,
 * before anything reaches the server: a Postgres (TypeORM) query operator
 * failed with "TypeError: Cannot convert a Symbol value to a string".
 *
 * answerReadsOf: a service's reads, made as they are made - the service's
 * own findBy, its statement compiled by StatementGenerator - up to the
 * request the client sends, which is written as above; then answered with
 * the rows `rowsFor` gives, as FORMAT JSON answers them. Every statement
 * sent is kept, in order.
 */
export function toClickhouseRequest(statement: Statement): URLSearchParams {
  return toSearchParams({
    database: "oneuptime",
    query: statement.query,
    query_params: statement.query_params,
    query_id: "0192f1a0-0000-7000-8000-000000012542",
  });
}

export interface AnsweredReads {
  statements: Array<Statement>;
}

export function answerReadsOf<TBaseModel extends AnalyticsBaseModel>(
  service: AnalyticsDatabaseService<TBaseModel>,
  rowsFor: (
    statement: Statement,
  ) => Array<JSONObject> = (): Array<JSONObject> => {
    return [];
  },
): AnsweredReads {
  const answered: AnsweredReads = { statements: [] };

  jest.spyOn(service, "executeQuery").mockImplementation((async (
    statement: Statement | string,
  ): Promise<unknown> => {
    if (!(statement instanceof Statement)) {
      throw new Error("A read sent as raw text, not as a statement.");
    }

    answered.statements.push(statement);
    toClickhouseRequest(statement);

    const data: Array<JSONObject> = rowsFor(statement);

    return {
      json: async (): Promise<JSONObject> => {
        return { data } as unknown as JSONObject;
      },
    };
  }) as never);

  return answered;
}
