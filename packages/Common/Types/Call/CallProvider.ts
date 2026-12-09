import { JSONObject } from "../JSON";

// Phone number from provider search
export interface AvailablePhoneNumber {
  phoneNumber: string; // "+14155550123"
  friendlyName: string; // "(415) 555-0123"
  locality?: string; // "San Francisco"
  region?: string; // "CA"
  country: string; // "US"
}

// Purchased phone number details
export interface PurchasedPhoneNumber {
  phoneNumberId: string; // Provider's ID (e.g., Twilio SID)
  phoneNumber: string;
}

// Owned phone number (already purchased in Twilio account)
export interface OwnedPhoneNumber {
  phoneNumberId: string; // Provider's ID (e.g., Twilio SID)
  phoneNumber: string; // "+14155550123"
  friendlyName: string; // "(415) 555-0123"
  voiceUrl?: string | undefined; // Current webhook URL configured
}

// Search options for available numbers
export interface SearchNumberOptions {
  countryCode: string;
  areaCode?: string;
  contains?: string;
  limit?: number;
}

// Options for dial operation
export interface DialOptions {
  toPhoneNumber: string;
  fromPhoneNumber: string;
  timeoutSeconds: number;
  statusCallbackUrl: string;
}

// Parsed incoming call data from webhook
export interface IncomingCallData {
  callId: string; // Provider's call ID
  callerPhoneNumber: string;
  calledPhoneNumber: string;
}

// Parsed dial status data from webhook
export interface DialStatusData {
  callId: string;
  dialStatus: "completed" | "busy" | "no-answer" | "failed" | "canceled";
  dialDurationSeconds?: number;
  /*
   * The incoming call itself had already ended when the dial finished, so
   * the caller is gone and nothing more can be played or dialed. A caller
   * who hangs up while the dialed phone is still ringing ends the dial too,
   * and dialStatus then looks like an unanswered dial.
   */
  callerHungUp: boolean;
}

// Express Request type for webhook parsing
export interface WebhookRequest {
  body: JSONObject;
  headers: { [key: string]: string | string[] | undefined };
  originalUrl: string;
  url: string;
  protocol: string;
  get: (name: string) => string | undefined;
}

// Call provider interface - all providers must implement this
export interface ICallProvider {
  // Phone number management
  searchAvailableNumbers(
    options: SearchNumberOptions,
  ): Promise<AvailablePhoneNumber[]>;
  listOwnedNumbers(): Promise<OwnedPhoneNumber[]>;
  purchaseNumber(
    phoneNumber: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber>;
  assignExistingNumber(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber>;
  releaseNumber(phoneNumberId: string): Promise<void>;
  updateWebhookUrl(phoneNumberId: string, webhookUrl: string): Promise<void>;

  /*
   * The language this provider speaks a policy's greetings in when they are
   * written in `greetingLanguage` (#11549): that language, when a voice of
   * it says them, else English - the words it is handed are written in it
   * (IncomingCallGreetingLanguage). English for none.
   */
  getGreetingLanguage(greetingLanguage?: string | null): string;

  /*
   * Voice response generation (provider-specific markup), each message
   * spoken as a policy's greetings written in `greetingLanguage` are.
   */
  generateGreetingResponse(
    message: string,
    greetingLanguage?: string | null,
  ): string;
  generateDialResponse(options: DialOptions): string;
  generateHangupResponse(
    message?: string,
    greetingLanguage?: string | null,
  ): string;
  generateEscalationResponse(
    message: string,
    nextDialOptions: DialOptions,
    greetingLanguage?: string | null,
  ): string;

  // Content-Type returned by voice response generation (defaults to "text/xml").
  getResponseContentType?(): "text/xml" | "application/json";

  // Webhook parsing
  parseIncomingCallWebhook(request: WebhookRequest): IncomingCallData;
  parseDialStatusWebhook(request: WebhookRequest): DialStatusData;

  // Webhook signature validation
  validateWebhookSignature(request: WebhookRequest, signature: string): boolean;
}
