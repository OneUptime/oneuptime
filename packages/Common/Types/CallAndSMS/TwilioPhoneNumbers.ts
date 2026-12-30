/*
 * THE LISTS OF PHONE NUMBERS OF A TWILIO CONFIG, a project's
 * (ProjectCallSMSConfig) or the server's own (GlobalConfig): the numbers
 * besides its primary one that calls go out from, and the numbers that SMS
 * go out from. In some countries no one number does both (#3020), so SMS
 * have a list of their own. The server picks the number of each message
 * (rust/crates/ou-notifications/src/twilio_numbers.rs).
 */

/*
 * Numbers in a list are separated by commas, as the forms ask - or by
 * semicolons or new lines, as people paste them. One character at a time:
 * linear on any text.
 */
const PHONE_NUMBER_LIST_SEPARATOR: RegExp = /[,;\n]/;

/*
 * What a list of numbers looks like: the example an empty Twilio SMS Phone
 * Numbers field shows, on a project's Twilio config and on the Admin
 * Dashboard's, and the one a refused list is told of. Two numbers in two
 * countries, each from a range kept for fiction - North America's 555-0100
 * to 555-0199 and the UK's 07700 900000 to 900999 - so a copied example
 * texts nobody. Never one country's numbers: OneUptime is used worldwide,
 * and which numbers can send SMS differs from country to country.
 */
export const PHONE_NUMBER_LIST_EXAMPLE: string = "+14155550123, +447700900123";

/*
 * The field of the server's answer to Send Test SMS and Send Test Call that
 * names the number the test went out from, as a real SMS or call to the same
 * phone would, so the dialog can say which of a config's numbers sent it.
 */
export const TEST_SEND_FROM_PHONE_NUMBER_FIELD: string = "fromPhoneNumber";

export default class TwilioPhoneNumbers {
  /*
   * The entries of a list as they were typed, without the empty ones a
   * trailing or doubled comma leaves.
   */
  public static getListEntries(text: string | null | undefined): Array<string> {
    if (!text || typeof text !== "string") {
      return [];
    }

    return text
      .split(PHONE_NUMBER_LIST_SEPARATOR)
      .map((entry: string): string => {
        return entry.trim();
      })
      .filter((entry: string): boolean => {
        return entry.length > 0;
      });
  }
}
