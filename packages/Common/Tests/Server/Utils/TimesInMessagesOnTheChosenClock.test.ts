/** @timezone UTC */

import IncidentSlaBreachNotice, {
  IncidentSlaBreachFacts,
} from "../../../Server/Utils/Incident/IncidentSlaBreachNotice";
import MissedCallNotification from "../../../Server/Utils/IncomingCall/MissedCallNotification";
import OnCallShiftReminderRunner from "../../../Server/Utils/OnCall/OnCallShiftReminderRunner";
import RequestOriginUtil from "../../../Server/Utils/RequestOrigin/RequestOriginUtil";
import OneUptimeDate from "../../../Types/Date";
import { MissedIncomingCallReason } from "../../../Types/IncomingCall/MissedIncomingCall";
import Timezone from "../../../Types/Timezone";
import { ClockFormat } from "../../../Types/UserClock";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT ONEUPTIME SENDS A PERSON, ON THE CLOCK THEY CHOSE (#10304).
 *
 * The server writes a person's times away from any browser, and wrote each
 * on a 12-hour clock: its own default. Each message below already wrote the
 * time in the person's zone; it now writes it on their clock too
 * (User.clockFormat): 24-hour for a person who chose it, 12-hour for one
 * who chose that, and on Automatic what the message always wrote - 12-hour,
 * and a shift reminder's 24-hour "Thu 3 Sep 18:00". The runtime's own clock
 * is 12-hour (en-US), as the server's is with no browser.
 */

// 5:14 in the afternoon, UTC: 18:14 in Berlin in November (CET).
const AFTERNOON: Date = new Date("2026-11-05T17:14:00.000Z");

const ANY_SPACE: RegExp = /\s/g;

const spaced: (text: string) => string = (text: string): string => {
  return text.replace(ANY_SPACE, " ");
};

interface Person {
  name: string;
  clockFormat: string | null;
  twelveHour: boolean;
}

const PEOPLE: ReadonlyArray<Person> = [
  { name: "on Automatic", clockFormat: null, twelveHour: true },
  {
    name: "who chose 12-hour",
    clockFormat: ClockFormat.TwelveHour,
    twelveHour: true,
  },
  {
    name: "who chose 24-hour",
    clockFormat: ClockFormat.TwentyFourHour,
    twelveHour: false,
  },
];

describe("the server's own clock", () => {
  test("is 12-hour, as every message always was", () => {
    expect(OneUptimeDate.getUserPrefers12HourFormat()).toBe(true);
    expect(OneUptimeDate.getPrefers12HourFormatFor(null)).toBe(true);
    expect(OneUptimeDate.getPrefers12HourFormatFor({ clockFormat: null })).toBe(
      true,
    );
  });

  test("gives way to the clock a person chose", () => {
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({
        clockFormat: ClockFormat.TwentyFourHour,
      }),
    ).toBe(false);
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({
        clockFormat: ClockFormat.TwelveHour,
      }),
    ).toBe(true);
  });

  test("a writer that kept a clock of its own keeps it on Automatic", () => {
    expect(OneUptimeDate.getPrefers12HourFormatFor(null, false)).toBe(false);
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({ clockFormat: null }, false),
    ).toBe(false);
    expect(
      OneUptimeDate.getPrefers12HourFormatFor(
        { clockFormat: ClockFormat.TwelveHour },
        false,
      ),
    ).toBe(true);
  });
});

describe.each(PEOPLE)("a person $name", (person: Person) => {
  test("reads a security email's When on their clock, in their zone", () => {
    const vars: { requestedAt: string } = RequestOriginUtil.getEmailVars({
      at: AFTERNOON,
      timezone: Timezone.EuropeBerlin,
      clockFormat: person.clockFormat,
    });

    expect(spaced(vars.requestedAt)).toBe(
      person.twelveHour ? "Nov 5, 2026, 6:14 PM CET" : "Nov 5, 2026, 18:14 CET",
    );
  });

  test("reads an SLA breach's deadline on their clock", () => {
    const facts: IncidentSlaBreachFacts = {
      breachType: "resolution",
      deadline: AFTERNOON,
      slaRuleName: "P1 customer SLA",
      incidentTitle: "Checkout API is down",
      incidentNumber: 42,
      incidentNumberWithPrefix: "INC-42",
      projectName: "Acme Prod",
      currentStateName: "Investigating",
      currentStateColor: undefined,
      severityName: "Critical",
      severityColor: undefined,
      openedAt: new Date("2026-11-05T15:00:00.000Z"),
      incidentViewLink: "https://oneuptime.com/dashboard/incidents/42",
      now: new Date("2026-11-05T17:20:00.000Z"),
    };

    const deadline: string = IncidentSlaBreachNotice.getMessages({
      facts: facts,
      recipient: {
        timezone: Timezone.EuropeBerlin,
        clockFormat: person.clockFormat,
        isOwner: true,
      },
    }).emailEnvelope.vars["deadline"] as string;

    expect(spaced(deadline)).toBe(
      person.twelveHour ? "Nov 5, 2026, 6:14 PM CET" : "Nov 5, 2026, 18:14 CET",
    );
  });

  test("reads a missed call's time on their clock", () => {
    const startedAt: string = MissedCallNotification.buildContent({
      call: {
        policyName: "Support line",
        projectName: "Acme Prod",
        callerPhoneNumber: "+15551230100",
        routingPhoneNumber: "+15551230199",
        reason: MissedIncomingCallReason.NoAnswer,
        statusMessage: "",
        startedAt: AFTERNOON,
        endedAt: new Date("2026-11-05T17:15:00.000Z"),
        attempts: [],
        incomingCallLogViewLink: "https://oneuptime.com/dashboard/calls/1",
      },
      isOwner: true,
      timezone: Timezone.EuropeBerlin,
      clockFormat: person.clockFormat,
    }).emailEnvelope.vars["callStartedAt"] as string;

    expect(spaced(startedAt)).toBe(
      person.twelveHour ? "Nov 5, 2026, 6:14 PM CET" : "Nov 5, 2026, 18:14 CET",
    );
  });

  test("reads an owner's notification on their clock, as the jobs write it", () => {
    const declaredAt: string =
      OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
        date: AFTERNOON,
        timezones: [Timezone.AmericaNew_York],
        use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor({
          clockFormat: person.clockFormat,
        }),
      });

    expect(spaced(declaredAt)).toBe(
      person.twelveHour
        ? "Nov 5, 2026, 12:14 PM EST"
        : "Nov 5, 2026, 12:14 EST",
    );
  });
});

describe("a shift reminder", () => {
  test("reads 24-hour on Automatic, as every reminder always did", () => {
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({ clockFormat: null }, false),
    ).toBe(false);
    expect(OneUptimeDate.getPrefers12HourFormatFor(undefined, false)).toBe(
      false,
    );
    expect(
      OneUptimeDate.getPrefers12HourFormatFor(
        { clockFormat: undefined },
        false,
      ),
    ).toBe(false);
    expect(OneUptimeDate.getPrefers12HourFormatFor({}, false)).toBe(false);
    expect(
      OnCallShiftReminderRunner.formatInstant(
        new Date("2026-09-03T16:00:00.000Z"),
        "Europe/Berlin",
      ),
    ).toBe("Thu 3 Sep 18:00 Europe/Berlin");
  });

  test("reads the clock its recipient chose", () => {
    const start: Date = new Date("2026-09-03T16:00:00.000Z");

    expect(
      OnCallShiftReminderRunner.formatInstant(
        start,
        "Europe/Berlin",
        OneUptimeDate.getPrefers12HourFormatFor(
          { clockFormat: ClockFormat.TwelveHour },
          false,
        ),
      ),
    ).toBe("Thu 3 Sep 6:00 PM Europe/Berlin");
    expect(
      OnCallShiftReminderRunner.formatInstant(
        start,
        "Europe/Berlin",
        OneUptimeDate.getPrefers12HourFormatFor(
          { clockFormat: ClockFormat.TwentyFourHour },
          false,
        ),
      ),
    ).toBe("Thu 3 Sep 18:00 Europe/Berlin");
  });

  test("says it whole, its time on the clock chosen, when a shift changes hands", () => {
    const message: { text?: string } & Record<string, unknown> =
      OnCallShiftReminderRunner.buildReassignedMessage({
        scheduleName: "Payments",
        projectId: "10304000-0000-4000-8000-0000000000c1",
        scheduleId: "10304000-0000-4000-8000-0000000000c2",
        shiftStartsAt: new Date("2026-09-03T16:00:00.000Z"),
        coveredBy: "Bob",
        timezone: "Europe/Berlin",
        use12HourFormat: true,
        dashboardUrl: "https://oneuptime.com/dashboard",
      }) as unknown as { text?: string } & Record<string, unknown>;

    expect(JSON.stringify(message)).toContain(
      "Your on-call shift on Payments at Thu 3 Sep 6:00 PM Europe/Berlin is now covered by Bob.",
    );
  });
});

describe("every moment of a year, in every zone of the sweep", () => {
  test("a message's time is on the clock its person chose, and in their zone", () => {
    const random: SeededRandom = seededRandom(10304);
    const zones: ReadonlyArray<Timezone> = [
      Timezone.UTC,
      Timezone.EuropeBerlin,
      Timezone.AsiaKolkata,
      Timezone.AmericaLos_Angeles,
    ];
    const start: number = Date.UTC(2026, 0, 1);

    for (let draw: number = 0; draw < 200; draw++) {
      const instant: Date = new Date(start + random(365 * 24 * 60) * 60 * 1000);
      const zone: Timezone = zones[random(zones.length)]!;
      const hour: number = Number(
        new Intl.DateTimeFormat("en-GB", {
          hour: "2-digit",
          hourCycle: "h23",
          timeZone: zone,
        }).format(instant),
      );

      const twentyFour: string = spaced(
        RequestOriginUtil.getEmailVars({
          at: instant,
          timezone: zone,
          clockFormat: ClockFormat.TwentyFourHour,
        }).requestedAt,
      );
      const twelve: string = spaced(
        RequestOriginUtil.getEmailVars({
          at: instant,
          timezone: zone,
          clockFormat: ClockFormat.TwelveHour,
        }).requestedAt,
      );

      expect(twentyFour).toContain(`, ${String(hour).padStart(2, "0")}:`);
      expect(twentyFour).not.toMatch(/ [AP]M /);
      expect(twelve).toContain(`, ${((hour + 11) % 12) + 1}:`);
      expect(twelve).toMatch(hour < 12 ? / AM / : / PM /);
    }
  });
});
