import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import { getOnCallLogNotificationLineWords } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { OnCallTestPageLineCode } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import { readOnCallTestPageDeliveryLine } from "../../../Types/OnCallDutyPolicy/OnCallTestPageLine";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";

/*
 * WHY A MESSAGE WAS NOT SENT, AS THE RUST SERVER WRITES IT, READ BY THE
 * DASHBOARD.
 *
 * rust/crates/ou-notifications/tests/fixtures/held_message_reasons.json has
 * the sentences the server writes into the log of an SMS, a call, a WhatsApp
 * or a Telegram message that its project held back, and into the
 * notification of the on-call page it is of: the channel off, the balance
 * used up, or the balance below what the message costs. ou-notifications'
 * own test holds the file to the sentences it writes. The Dashboard reads
 * each back and says it in the reader's language.
 */

type Reasons = { off: string; usedUp: string; tooLow: string };

const REASONS: Record<string, Reasons> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../..",
      "rust/crates/ou-notifications/tests/fixtures/held_message_reasons.json",
    ),
    "utf8",
  ),
);

const GERMAN: Translator = createTranslator((text: string) => {
  return (germanLocale as unknown as Record<string, string>)[text];
}, "de");

describe.each([
  OnCallPageChannel.SMS,
  OnCallPageChannel.Call,
  OnCallPageChannel.WhatsApp,
  OnCallPageChannel.Telegram,
])("why no message was sent by %s", (channel: OnCallPageChannel) => {
  const reasons: Reasons = REASONS[channel]!;

  test("is read as what it says", () => {
    expect(
      readOnCallTestPageDeliveryLine({ statusMessage: reasons.off, channel }),
    ).toEqual({ code: OnCallTestPageLineCode.ChannelOff, channel });
    expect(
      readOnCallTestPageDeliveryLine({
        statusMessage: reasons.usedUp,
        channel,
      }),
    ).toEqual({ code: OnCallTestPageLineCode.ProjectBalanceTooLow, channel });
    expect(
      readOnCallTestPageDeliveryLine({
        statusMessage: reasons.tooLow,
        channel,
      }),
    ).toEqual({
      code: OnCallTestPageLineCode.ProjectBalanceTooLow,
      channel,
      balance: "0.05\u00A0USD",
      cost: "0.10\u00A0USD",
    });
  });

  test("is shown in the reader's language", () => {
    for (const statusMessage of Object.values(reasons)) {
      const words: string | null = getOnCallLogNotificationLineWords(GERMAN, {
        statusMessage,
        channel,
      });

      expect(words).toBeTruthy();
      expect(words).not.toContain("in this project");
      expect(words).not.toContain("This project's balance");
    }
  });
});
