import { jest } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import SecurityDataArrivals, {
  SecurityDataArrivalsRead,
} from "../../../Server/Utils/SecurityEvent/SecurityDataArrivals";

/*
 * THE SECURITY CRONS' ONE READ, ANSWERED IN MEMORY (#12148).
 *
 * Each security cron reads its projects with one statement through its
 * service's repository (SecurityProjectReads), and the arrival stamps of
 * the tables its turns read (SecurityDataArrivals). These answer both, and
 * keep what was asked.
 */

export interface AnsweredProjectReads {
  // Each statement the cron sent: its SQL and its parameters.
  statements: Array<{ sql: string; params: Array<unknown> }>;
}

// The service's repository answers every statement with these rows.
export function answerProjectReads(
  service: { getRepository: () => unknown },
  rows: Array<Record<string, unknown>>,
): AnsweredProjectReads {
  const answered: AnsweredProjectReads = { statements: [] };

  jest.spyOn(service, "getRepository").mockReturnValue({
    manager: {
      query: async (
        sql: string,
        params: Array<unknown>,
      ): Promise<Array<Record<string, unknown>>> => {
        answered.statements.push({ sql, params });
        return rows;
      },
    },
  } as never);

  return answered;
}

// A table's stamps: each project's latest insert (ms); `since` for the rest.
export function stampsOf(
  stamps: Record<string, number>,
  since: number = 0,
): SecurityDataArrivalsRead {
  return {
    since,
    arrivedAt: (projectId: string): number => {
      return Math.max(since, stamps[projectId] ?? since);
    },
  };
}

// The stamps each table answers with (null: unknown); what was read is kept.
export function answerArrivals(
  byTable: Record<string, SecurityDataArrivalsRead | null>,
): SpyInstance<typeof SecurityDataArrivals.read> {
  return jest
    .spyOn(SecurityDataArrivals, "read")
    .mockImplementation(
      async (tableName: string): Promise<SecurityDataArrivalsRead | null> => {
        return byTable[tableName] ?? null;
      },
    );
}
