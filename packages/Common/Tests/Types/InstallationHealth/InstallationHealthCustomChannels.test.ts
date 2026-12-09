import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelHealthEntry,
  CustomChannelHealthFact,
} from "../../../Types/CustomNotificationChannel/CustomChannelHealth";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_CUSTOM_CHANNEL_PAGES_EVERYONE_WORDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { describe, expect, test } from "@jest/globals";

/*
 * A CUSTOM CHANNEL THAT STOPS DELIVERING, ON ONEUPTIME HEALTH (#12943).
 *
 * A custom channel is often how a page reaches a phone at all, and when
 * its service went down only the server's log said so. OneUptime Health
 * now lists each channel that is on and whose pages fail, since when and
 * why ("HTTP 503") - never its URL:
 *
 *   - something to fix when it pages everyone: everybody's rules page
 *     through it, so on-call pages may reach nobody;
 *   - worth a look when people add it to their rules themselves;
 *   - fixed on the Custom Channels page, under Settings;
 *   - gone once a page or a test gets through, and never said of a channel
 *     that is untested, working, or turned off (the reader leaves those out),
 *     nor while custom channels are not active (the reader answers null).
 */

const SINCE: Date = new Date("2026-12-04T08:12:00.000Z");

const PAGER_ID: string = "c4a10000-0000-4000-8000-000000000001";
const CORPO_ID: string = "c4a10000-0000-4000-8000-000000000002";

function fact(data: {
  id: string;
  name: string;
  pagesEveryone: boolean;
  failure?: CustomChannelFailure;
  statusCode?: number;
  delivered?: boolean;
}): CustomChannelHealthFact {
  let entry: CustomChannelHealthEntry = CustomChannelHealthUtil.readEntry(null);

  if (data.delivered) {
    entry = CustomChannelHealthUtil.withOutcome(
      entry,
      { isDelivered: true },
      SINCE,
    );
  }

  if (data.failure) {
    entry = CustomChannelHealthUtil.withOutcome(
      entry,
      {
        isDelivered: false,
        failure: data.failure,
        statusCode: data.statusCode,
        attempts: 3,
      },
      SINCE,
    );
  }

  return CustomChannelHealthUtil.getFact({
    id: data.id,
    name: data.name,
    pagesEveryone: data.pagesEveryone,
    deliveryHealth: CustomChannelHealthUtil.toJSON(entry),
  });
}

function facts(
  customChannels: Array<CustomChannelHealthFact> | null | undefined,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    customChannels: customChannels,
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
}

describe("a custom channel whose pages fail", () => {
  test("one that pages everyone is something to fix: since when, why, and where to fix it", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts([
          fact({
            id: CORPO_ID,
            name: "CorpoApp",
            pagesEveryone: true,
            failure: CustomChannelFailure.HttpStatus,
            statusCode: 503,
          }),
        ]),
      );

    expect(findings).toEqual([
      {
        id: `${InstallationHealthFindingId.CustomChannelFailing}-${CORPO_ID}`,
        level: InstallationHealthLevel.Fix,
        title: "Custom channel",
        words: INSTALLATION_HEALTH_CUSTOM_CHANNEL_PAGES_EVERYONE_WORDS,
        fix: INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.CustomChannelFailing
        ].fix,
        values: {
          name: "CorpoApp",
          reason: "HTTP 503",
          since: "2026-12-04 08:12 UTC",
        },
        times: { since: SINCE.toISOString() },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.customChannels,
        // Every finding links its guide, with the commands for each install (#12794).
        guidePath: ONEUPTIME_HEALTH_GUIDES.customChannel,
        sentence:
          "Custom channel CorpoApp pages everyone, and its pages have failed since 2026-12-04 08:12 UTC (HTTP 503), so on-call pages may reach nobody.",
        fixSentence:
          "Check the service at the channel's URL, then select Send test on the Custom Channels page in the Admin Dashboard, under Settings.",
      },
    ]);
    expect(INSTALLATION_HEALTH_ADMIN_PATHS.customChannels).toBe(
      "/admin/settings/custom-channels",
    );
  });

  test("one people add themselves is worth a look, in its own words", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts([
        fact({
          id: PAGER_ID,
          name: "Pager",
          pagesEveryone: false,
          failure: CustomChannelFailure.Timeout,
        }),
      ]),
    )[0]!;

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "Pages through custom channel Pager have failed since 2026-12-04 08:12 UTC (no answer in time), so they don't arrive.",
    );
  });

  test("one finding a channel, named by its id, those that page everyone first", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts([
          fact({
            id: PAGER_ID,
            name: "Pager",
            pagesEveryone: false,
            failure: CustomChannelFailure.ConnectionRefused,
          }),
          fact({
            id: CORPO_ID,
            name: "CorpoApp",
            pagesEveryone: true,
            failure: CustomChannelFailure.HttpStatus,
            statusCode: 502,
          }),
        ]),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `custom-channel-failing-${CORPO_ID}`,
      `custom-channel-failing-${PAGER_ID}`,
    ]);
  });

  test("nothing is said of a channel working or untested, nor with none on, none read, or custom channels not active", () => {
    for (const customChannels of [
      [
        fact({
          id: CORPO_ID,
          name: "CorpoApp",
          pagesEveryone: true,
          delivered: true,
        }),
        fact({ id: PAGER_ID, name: "Pager", pagesEveryone: true }),
      ],
      [],
      null,
      undefined,
    ]) {
      expect(InstallationHealthUtil.evaluate(facts(customChannels))).toEqual(
        [],
      );
    }
  });

  test("a page that gets through after failures clears it", () => {
    const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.withOutcome(
      CustomChannelHealthUtil.withOutcome(
        CustomChannelHealthUtil.readEntry(null),
        {
          isDelivered: false,
          failure: CustomChannelFailure.HttpStatus,
          statusCode: 503,
          attempts: 3,
        },
        SINCE,
      ),
      { isDelivered: true },
      new Date(SINCE.getTime() + 60_000),
    );

    expect(
      InstallationHealthUtil.evaluate(
        facts([
          CustomChannelHealthUtil.getFact({
            id: CORPO_ID,
            name: "CorpoApp",
            pagesEveryone: true,
            deliveryHealth: CustomChannelHealthUtil.toJSON(entry),
          }),
        ]),
      ),
    ).toEqual([]);
  });

  test("the answer says custom channels were looked at, and reads back whole", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts([
        fact({
          id: CORPO_ID,
          name: "CorpoApp",
          pagesEveryone: true,
          failure: CustomChannelFailure.Certificate,
        }),
      ]),
      addressProof: null,
      checkedAt: SINCE.toISOString(),
    });

    expect(answer.checked).toContain(InstallationHealthCheck.CustomChannels);
    expect(answer.findings[0]!.values["reason"]).toBe(
      "TLS certificate refused",
    );
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });
});
