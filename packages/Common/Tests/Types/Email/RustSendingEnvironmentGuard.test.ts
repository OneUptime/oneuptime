import ServerTwilioEnvironment from "../../../Types/CallAndSMS/ServerTwilioEnvironment";
import ServerEmailEnvironment from "../../../Types/Email/ServerEmailEnvironment";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE RUST SERVER TELLS OF THE GLOBAL_EMAIL_ AND GLOBAL_TWILIO_ VARIABLES IS WHAT THIS CODE
 * SAYS (#17302).
 *
 * The Admin Dashboard shows the settings that environment variables set as
 * the server answers them. The Rust server has a reading of its own
 * (rust/crates/ou-notifications/src/email_settings/environment.rs,
 * telephony_config/twilio_variables.rs, rust/crates/ou-domain-core/src/server_config.rs),
 * whose tests answer the environments of this file. The answers here are
 * the ones of ServerEmailEnvironment and ServerTwilioEnvironment: a change
 * of either fails this test, and once the file has it
 * (UPDATE_RUST_SENDING_ENVIRONMENT=1) the Rust ones.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/sending_environment.json",
);

type Case = {
  name: string;
  environment: Record<string, string>;
  isBillingEnabled?: boolean;
  answer: unknown;
};

type Fixture = { email: Array<Case>; twilio: Array<Case> };

function answered(
  cases: Array<Case>,
  answer: (asked: Case) => unknown,
): Array<Case> {
  return cases.map((asked: Case): Case => {
    return { ...asked, answer: answer(asked) };
  });
}

describe("What the Rust server tells of the variables it sends with", () => {
  test("is what this code says", () => {
    const fixture: Fixture = JSON.parse(fs.readFileSync(FIXTURE_FILE, "utf8"));
    const said: Fixture = {
      email: answered(fixture.email, (asked: Case): unknown => {
        return ServerEmailEnvironment.toAnswer(
          ServerEmailEnvironment.read(asked.environment),
        );
      }),
      twilio: answered(fixture.twilio, (asked: Case): unknown => {
        return ServerTwilioEnvironment.toAnswer(
          ServerTwilioEnvironment.read(asked.environment),
          ServerTwilioEnvironment.readCallVoice(asked.environment),
          ServerTwilioEnvironment.readLetProjectsChooseCallVoice(
            asked.environment,
            { isBillingEnabled: asked.isBillingEnabled === true },
          ),
        );
      }),
    };

    if (process.env["UPDATE_RUST_SENDING_ENVIRONMENT"]) {
      fs.writeFileSync(
        FIXTURE_FILE,
        `${JSON.stringify(said as unknown as JSONObject, null, 1)}\n`,
      );
      return;
    }

    expect(fixture).toEqual(said);
  });
});
