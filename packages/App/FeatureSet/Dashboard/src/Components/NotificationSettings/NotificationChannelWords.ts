import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE WORDS NOTIFICATION SETTINGS' COLUMNS ARE DRAWN WITH, WHERE A LABEL'S
 * BARE WORD MEANS SOMETHING ELSE (#7178).
 *
 * "Call" is a function call in Chinese (调用) and "Push" a payment in Arabic
 * (الدفع), so those two columns are drawn by keys that name their meaning
 * (Common/Types/MeaningKeys), which read as the label in English. Every
 * other column is drawn by its label.
 *
 * By the column's English label, which is also how the setup checklist
 * names the channels a person switched on with nothing behind them ("You
 * switched on SMS and Call, ...", #11523): a sentence about the columns
 * names them as the columns are drawn. React-free, so the checklist's pure
 * model reads it too.
 */
export const NOTIFICATION_CHANNEL_WORDS: Readonly<{
  Call: string;
  Push: string;
}> = {
  Call: translationKey("Call (phone call)"),
  Push: translationKey("Push (push notification)"),
};

// The key a column with this English label is drawn with: its own word, or the label.
export const getChannelWordOfLabel: (label: string) => string = (
  label: string,
): string => {
  if (label === "Call" || label === "Push") {
    return NOTIFICATION_CHANNEL_WORDS[label];
  }

  return label;
};
