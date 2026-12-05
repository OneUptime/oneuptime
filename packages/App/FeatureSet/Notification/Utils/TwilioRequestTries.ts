import { AsyncLocalStorage } from "async_hooks";

/*
 * HOW MANY TIMES AN SMS OR A CALL WAS HANDED TO TWILIO (#12947).
 *
 * Every request a Twilio client of OneUptime makes goes through its
 * TwilioHttpClient, which sends one again when Twilio answered 429 or it
 * never reached Twilio. A send counts the requests made while it runs -
 * Twilio's client hands back none of that - and its log says how many there
 * were (SmsLog's and CallLog's attempts).
 *
 * Kept per send, through every await and wait of it (AsyncLocalStorage),
 * so two sends on one pooled client never count each other's. Outside a
 * send, a request counts for nothing.
 */
export default class TwilioRequestTries {
  private static readonly sends: AsyncLocalStorage<TwilioRequestTries> =
    new AsyncLocalStorage<TwilioRequestTries>();

  // The requests made to Twilio while this send ran.
  public count: number = 0;

  // One request to Twilio is being made: it counts for the send running now.
  public static countOne(): void {
    const tries: TwilioRequestTries | undefined =
      TwilioRequestTries.sends.getStore();

    if (tries) {
      tries.count++;
    }
  }

  // Runs `send`, counting the requests to Twilio it makes.
  public run<T>(send: () => Promise<T>): Promise<T> {
    return TwilioRequestTries.sends.run(this, send);
  }
}
