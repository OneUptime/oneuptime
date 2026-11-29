import { translationKey } from "Common/Types/Translator";

/*
 * THE WORDS OF AN SMS LOG'S ERROR CODE LINK (#11417), apart from the
 * component that draws them (SmsErrorCode): the App's tests read them, and
 * those run with no React installed (AppTestsLoadDashboardWithoutItsPackages).
 */

// The link's name for a screen reader, and its hover tip.
export const TWILIO_ERROR_CODE_LINK_TITLE: string = translationKey(
  "Twilio's page for error {{code}}, in a new tab",
);
