/*
 * What the client throws: the API refused a request (OneUptimeApiError, with
 * the status and the answer), or the SDK could not make or read one
 * (OneUptimeSdkError).
 */

// The API answered with an error: `status` is the HTTP status, `body` what it said.
export class OneUptimeApiError extends Error {
  public readonly status: number;
  public readonly body: unknown;

  public constructor(data: {
    status: number;
    statusText: string;
    body: unknown;
  }) {
    super(OneUptimeApiError.messageOf(data));
    this.name = "OneUptimeApiError";
    this.status = data.status;
    this.body = data.body;
  }

  // The API's own words (`{"message": "..."}`), else its status.
  private static messageOf(data: {
    status: number;
    statusText: string;
    body: unknown;
  }): string {
    const body: unknown = data.body;

    if (
      body !== null &&
      typeof body === "object" &&
      typeof (body as Record<string, unknown>)["message"] === "string"
    ) {
      return (body as Record<string, string>)["message"] as string;
    }

    const statusText: string = data.statusText ? ` ${data.statusText}` : "";

    return `OneUptime answered ${data.status}${statusText}.`;
  }
}

// The SDK could not send a request, or could not read what the API answered.
export class OneUptimeSdkError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "OneUptimeSdkError";
  }
}
