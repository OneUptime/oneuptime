import HTTPResponse from "../../Types/API/HTTPResponse";
import ServerTwilioEnvironment, {
  ServerTwilioEnvironmentAnswer,
} from "../../Types/CallAndSMS/ServerTwilioEnvironment";
import { JSONObject } from "../../Types/JSON";
import fs from "fs";
import path from "path";

/*
 * WHAT THE SERVER TELLS OF THE VARIABLES IT SENDS WITH, for the tests of the
 * pages that show it: the cases that the server's own test holds it to
 * (rust/crates/ou-domain-core/tests/domain/server_config.rs). A page that
 * needs another answer gets another case there, never an answer of its own.
 */

export interface SendingEnvironmentCase {
  name: string;
  environment: Record<string, string>;
  isBillingEnabled?: boolean | undefined;
  answer: JSONObject;
}

export type SendingEnvironmentChannel = "email" | "twilio";

const CASES: Record<
  SendingEnvironmentChannel,
  Array<SendingEnvironmentCase>
> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../..",
      "rust/crates/ou-domain-core/tests/fixtures/sending_environment.json",
    ),
    "utf8",
  ),
);

export function getSendingEnvironmentCases(
  channel: SendingEnvironmentChannel,
): Array<SendingEnvironmentCase> {
  return CASES[channel];
}

export function getSendingEnvironmentCase(
  channel: SendingEnvironmentChannel,
  name: string,
): SendingEnvironmentCase {
  const found: SendingEnvironmentCase | undefined = CASES[channel].find(
    (candidate: SendingEnvironmentCase): boolean => {
      return candidate.name === name;
    },
  );

  if (!found) {
    throw new Error(
      `The server is held to no answer for "${name}": add it to rust/crates/ou-domain-core/tests/fixtures/sending_environment.json.`,
    );
  }

  return found;
}

// The server's response to the page that asks, in the case of this name.
export function answerSendingEnvironmentAs(
  channel: SendingEnvironmentChannel,
  name: string,
): () => Promise<HTTPResponse<JSONObject>> {
  const { answer }: SendingEnvironmentCase = getSendingEnvironmentCase(
    channel,
    name,
  );

  return async (): Promise<HTTPResponse<JSONObject>> => {
    return new HTTPResponse<JSONObject>(200, answer, {});
  };
}

// The same answer as the page's cards are handed it (useServerTwilioEnvironment).
export function readTwilioEnvironmentAs(name: string): {
  isLoading: boolean;
  answer: ServerTwilioEnvironmentAnswer;
} {
  return {
    isLoading: false,
    answer: ServerTwilioEnvironment.answerFromJSON(
      getSendingEnvironmentCase("twilio", name).answer,
    ),
  };
}
