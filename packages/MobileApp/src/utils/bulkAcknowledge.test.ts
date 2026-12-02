import { describe, expect, test } from "@jest/globals";
import {
  acknowledgeEach,
  confirmAcknowledgeAll,
  describeAcknowledgeAll,
  type AcknowledgeOutcome,
  type RecordNoun,
} from "./bulkAcknowledge";

const INCIDENTS: RecordNoun = { one: "incident", many: "incidents" };

describe("acknowledgeEach", () => {
  test("acknowledges every record and counts how each went", async () => {
    const outcomes: Record<string, AcknowledgeOutcome | "throw"> = {
      a: "completed",
      b: "queued",
      c: "throw",
      d: "skipped",
      e: "completed",
    };
    const seen: Array<string> = [];

    const summary: Awaited<ReturnType<typeof acknowledgeEach>> =
      await acknowledgeEach(Object.keys(outcomes), async (id: string) => {
        seen.push(id);
        const outcome: AcknowledgeOutcome | "throw" = outcomes[id]!;
        if (outcome === "throw") {
          throw new Error("502");
        }
        return outcome;
      });

    // A failure does not stop the run; a skipped record is not counted.
    expect(seen.sort()).toEqual(["a", "b", "c", "d", "e"]);
    expect(summary).toEqual({
      attempted: 4,
      completed: 2,
      queued: 1,
      failed: 1,
    });
  });

  test("keeps no more than a few requests in flight at once", async () => {
    let inFlight: number = 0;
    let most: number = 0;

    await acknowledgeEach(
      Array.from({ length: 10 }, (_: unknown, index: number) => {
        return index;
      }),
      async () => {
        inFlight += 1;
        most = Math.max(most, inFlight);
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 1);
        });
        inFlight -= 1;
        return "completed";
      },
      3,
    );

    expect(most).toBe(3);
  });

  test("an empty list does nothing", async () => {
    await expect(
      acknowledgeEach([], async () => {
        return "completed";
      }),
    ).resolves.toEqual({ attempted: 0, completed: 0, queued: 0, failed: 0 });
  });
});

describe("confirmAcknowledgeAll", () => {
  test("names how many, and that their pages stop escalating", () => {
    expect(confirmAcknowledgeAll(3, INCIDENTS)).toEqual({
      title: "Acknowledge 3 incidents?",
      message:
        "Your team sees you are on each of them, and their on-call pages stop escalating.",
      confirmLabel: "Acknowledge All",
    });
  });
});

describe("describeAcknowledgeAll", () => {
  test("a clean run is one success toast", () => {
    expect(
      describeAcknowledgeAll(
        { attempted: 3, completed: 3, queued: 0, failed: 0 },
        INCIDENTS,
      ),
    ).toEqual({
      kind: "toast",
      message: "3 incidents acknowledged",
      tone: "success",
    });
    expect(
      describeAcknowledgeAll(
        { attempted: 1, completed: 1, queued: 0, failed: 0 },
        { one: "alert", many: "alerts" },
      ),
    ).toEqual({
      kind: "toast",
      message: "1 alert acknowledged",
      tone: "success",
    });
  });

  test("offline, it says what will sync later", () => {
    expect(
      describeAcknowledgeAll(
        { attempted: 2, completed: 0, queued: 2, failed: 0 },
        INCIDENTS,
      ),
    ).toEqual({
      kind: "toast",
      message: "2 incidents queued — will sync when online",
      tone: "warning",
    });
    expect(
      describeAcknowledgeAll(
        { attempted: 3, completed: 2, queued: 1, failed: 0 },
        INCIDENTS,
      ),
    ).toEqual({
      kind: "toast",
      message: "2 acknowledged, 1 queued — will sync when online",
      tone: "warning",
    });
  });

  test("any failure is an alert, since those records are still paging", () => {
    expect(
      describeAcknowledgeAll(
        { attempted: 5, completed: 3, queued: 0, failed: 2 },
        INCIDENTS,
      ),
    ).toEqual({
      kind: "alert",
      title: "Some incidents were not acknowledged",
      message:
        "2 of 5 incidents could not be acknowledged and are still unacknowledged.",
    });
    expect(
      describeAcknowledgeAll(
        { attempted: 2, completed: 0, queued: 0, failed: 2 },
        INCIDENTS,
      ),
    ).toEqual({
      kind: "alert",
      title: "Could not acknowledge the incidents",
      message:
        "All 2 incidents are still unacknowledged. Check your connection and try again.",
    });
  });

  test("says nothing when nothing was tried", () => {
    expect(
      describeAcknowledgeAll(
        { attempted: 0, completed: 0, queued: 0, failed: 0 },
        INCIDENTS,
      ),
    ).toBeNull();
  });
});
