import { describe, expect, test } from "@jest/globals";
import {
  groupQueueFailureReasons,
  parseQueueFailuresAnswer,
  QUEUE_FAILURE_REASON_LENGTH,
  QUEUE_FAILURE_REASONS_LISTED,
  QueueFailureReason,
  UNCHECKED_QUEUE_FAILURES,
} from "../../../Types/InstallationHealth/QueueFailures";

/*
 * The Background Queues page's "Why jobs failed" card (#12785): a queue's
 * latest failed jobs grouped by the reason each gave, and the answer the
 * browser reads.
 */

describe("a queue's failed jobs, by their reasons", () => {
  test("reads jobs that failed the same way with different stacks as one reason, the most frequent first", () => {
    expect(
      groupQueueFailureReasons([
        {
          failedReason: "connect ECONNREFUSED 10.0.0.4:8123\n    at a.js:1",
          failedAt: "2026-12-04T09:00:00.000Z",
        },
        {
          failedReason: "Memory limit (total) exceeded",
          failedAt: "2026-12-04T11:00:00.000Z",
        },
        {
          failedReason: "connect ECONNREFUSED 10.0.0.4:8123\r\n    at b.js:2",
          failedAt: "2026-12-04T10:00:00.000Z",
        },
      ]),
    ).toEqual([
      {
        reason: "connect ECONNREFUSED 10.0.0.4:8123",
        count: 2,
        lastFailedAt: "2026-12-04T10:00:00.000Z",
      },
      {
        reason: "Memory limit (total) exceeded",
        count: 1,
        lastFailedAt: "2026-12-04T11:00:00.000Z",
      },
    ]);
  });

  test("groups the jobs that gave no reason as one, said as none", () => {
    expect(
      groupQueueFailureReasons([
        { failedReason: null, failedAt: null },
        { failedReason: "   ", failedAt: "2026-12-04T09:00:00.000Z" },
      ]),
    ).toEqual([
      { reason: null, count: 2, lastFailedAt: "2026-12-04T09:00:00.000Z" },
    ]);
  });

  test("lists the latest first among reasons given as often, at most the reasons listed, each cut to the length shown", () => {
    const reasons: Array<QueueFailureReason> = groupQueueFailureReasons(
      Array.from({ length: QUEUE_FAILURE_REASONS_LISTED + 2 }).map(
        (
          _value: unknown,
          index: number,
        ): { failedReason: string; failedAt: string } => {
          return {
            failedReason: `Reason ${index} ${"x".repeat(QUEUE_FAILURE_REASON_LENGTH)}`,
            failedAt: `2026-12-04T0${index}:00:00.000Z`,
          };
        },
      ),
    );

    expect(reasons).toHaveLength(QUEUE_FAILURE_REASONS_LISTED);
    expect(reasons[0]?.reason?.startsWith("Reason 6 ")).toBe(true);
    expect(reasons[0]?.reason).toHaveLength(QUEUE_FAILURE_REASON_LENGTH);
  });
});

describe("the answer the browser reads", () => {
  test("keeps each queue with its counts and reasons, and the queues that could not be read", () => {
    expect(
      parseQueueFailuresAnswer({
        checked: true,
        queues: [
          {
            queueName: "Telemetry",
            failed: 40,
            waiting: "1200",
            reasons: [
              {
                reason: "Memory limit (total) exceeded",
                count: 3,
                lastFailedAt: "2026-12-04T11:00:00.000Z",
              },
              { reason: null, count: 1, lastFailedAt: null },
              // Without a count: no reason of the card.
              { reason: "Lost", count: 0 },
            ],
          },
          // Without its name: no queue of the card.
          { failed: 2 },
        ],
        unreadQueues: ["Workflow", "", 7],
      }),
    ).toEqual({
      checked: true,
      queues: [
        {
          queueName: "Telemetry",
          failed: 40,
          waiting: 1200,
          reasons: [
            {
              reason: "Memory limit (total) exceeded",
              count: 3,
              lastFailedAt: "2026-12-04T11:00:00.000Z",
            },
            { reason: null, count: 1, lastFailedAt: null },
          ],
        },
      ],
      unreadQueues: ["Workflow"],
    });
  });

  test("reads missing lists as none, and is no answer without its checked flag", () => {
    expect(parseQueueFailuresAnswer({ checked: false })).toEqual(
      UNCHECKED_QUEUE_FAILURES,
    );
    expect(parseQueueFailuresAnswer("<html>Bad gateway</html>")).toBe(null);
    expect(parseQueueFailuresAnswer({ queues: [] })).toBe(null);
  });
});
