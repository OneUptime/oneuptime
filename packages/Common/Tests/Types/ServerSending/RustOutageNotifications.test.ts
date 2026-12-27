import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  SERVER_ALERT_DESTINATION_PROBLEMS,
  ServerAlertDestinationKind,
  ServerAlertDestinationRegion,
} from "../../../Types/ServerSending/ServerAlertDestinations";
import {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import ServerAlertsAnswerUtil, {
  SERVER_ALERT_NOT_SENT_REASONS,
  ServerAlertsAnswer,
  ServerAlertTestAnswer,
  ServerAlertToldRow,
} from "../../../Types/ServerSending/ServerAlertsAnswer";

/*
 * WHAT THE RUST SERVER ANSWERS THE OUTAGE NOTIFICATIONS CARD (#13063).
 *
 * What is told, when and through what stands in Rust alone. The Admin
 * Dashboard keeps the names and the sentences it reads, and says each in
 * the reader's language only when it is one of its own, word for word.
 * rust/crates/ou-workers/tests/fixtures/outage_notifications.json holds the
 * server's, kept by its own test (server_alert_destinations/tests.rs).
 */

interface RustOutageNotifications {
  answer: ServerAlertsAnswer;
  testAnswer: ServerAlertTestAnswer;
  notSentReasons: Array<string>;
  destinationKinds: Array<string>;
  destinationRegions: Array<string>;
  destinationProblems: Array<string>;
}

const RUST: RustOutageNotifications = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../..",
      "rust/crates/ou-workers/tests/fixtures/outage_notifications.json",
    ),
    "utf8",
  ),
) as RustOutageNotifications;

describe("what the Rust server answers the Outage Notifications card", () => {
  test("is read whole: whom each way reaches, and what each subject last told", () => {
    expect(ServerAlertsAnswerUtil.parseAnswer(RUST.answer)).toEqual(
      RUST.answer,
    );
  });

  test("lists every subject the card has words for, in its order", () => {
    expect(
      RUST.answer.told!.map((row: ServerAlertToldRow): string => {
        return row.subject;
      }),
    ).toEqual(Object.values(ServerAlertSubject));
  });

  test("names every way and both conditions as the card does", () => {
    const findings: ServerAlertToldRow | undefined = RUST.answer.told!.find(
      (row: ServerAlertToldRow): boolean => {
        return row.subject === ServerAlertSubject.HealthFindings;
      },
    );

    // Every way is chosen and works, and what is found goes by each of them.
    expect(findings!.channels).toEqual(Object.values(ServerAlertChannel));

    const conditions: Array<string | null> = RUST.answer.told!.map(
      (row: ServerAlertToldRow): string | null => {
        return row.told;
      },
    );

    expect(new Set(conditions)).toEqual(
      new Set([null, ...Object.values(ServerAlertCondition)]),
    );
  });

  test("a test's results are read whole", () => {
    expect(ServerAlertsAnswerUtil.parseTestAnswer(RUST.testAnswer)).toEqual(
      RUST.testAnswer,
    );
  });

  test("why a way did not take it, and why a destination is refused, are sentences the pages translate", () => {
    expect(RUST.notSentReasons).toEqual(
      Object.values(SERVER_ALERT_NOT_SENT_REASONS),
    );
    expect(RUST.destinationProblems).toEqual(
      Object.values(SERVER_ALERT_DESTINATION_PROBLEMS),
    );
  });

  test("the destinations' kinds and regions are those of the card's form", () => {
    expect(RUST.destinationKinds).toEqual(
      Object.values(ServerAlertDestinationKind),
    );
    expect(RUST.destinationRegions).toEqual(
      Object.values(ServerAlertDestinationRegion),
    );
  });
});
