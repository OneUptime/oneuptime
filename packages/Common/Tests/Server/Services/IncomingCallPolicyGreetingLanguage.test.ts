import IncomingCallPolicy from "../../../Models/DatabaseModels/IncomingCallPolicy";
import IncomingCallPolicyService from "../../../Server/Services/IncomingCallPolicyService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import BadDataException from "../../../Types/Exception/BadDataException";
import { INCOMING_CALL_GREETING_LANGUAGES } from "../../../Types/IncomingCall/IncomingCallGreetingLanguage";
import ObjectID from "../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * AN INCOMING CALL POLICY'S GREETING LANGUAGE, HOWEVER IT IS WRITTEN (#11549).
 *
 * The Dashboard, the API, Terraform, MCP and workflows all write a policy
 * through its service: a language a call can be spoken in is stored as the
 * list writes it, an empty one as none - English - and anything else is
 * refused, before anything is looked up, so a typo says so instead of
 * leaving the greetings in English without a word.
 */

type Check = (write: unknown) => Promise<void>;

const hooks: {
  checkCreateBeforeReferences: Check;
  checkUpdateBeforeReferences: Check;
} = IncomingCallPolicyService as unknown as {
  checkCreateBeforeReferences: Check;
  checkUpdateBeforeReferences: Check;
};

function newPolicy(greetingLanguage?: unknown): IncomingCallPolicy {
  const policy: IncomingCallPolicy = new IncomingCallPolicy();
  policy.projectId = new ObjectID("11549000-0000-4000-8000-000000000001");
  policy.name = "Support Hotline";

  if (greetingLanguage !== undefined) {
    (policy as unknown as { greetingLanguage: unknown }).greetingLanguage =
      greetingLanguage;
  }

  return policy;
}

async function create(policy: IncomingCallPolicy): Promise<void> {
  await hooks.checkCreateBeforeReferences({
    data: policy,
    props: { isRoot: true },
  } as CreateBy<IncomingCallPolicy>);
}

async function update(data: Record<string, unknown>): Promise<void> {
  await hooks.checkUpdateBeforeReferences({
    query: { _id: "11549000-0000-4000-8000-000000000002" },
    data: data,
    props: { isRoot: true },
  } as unknown as UpdateBy<IncomingCallPolicy>);
}

describe("a policy created", () => {
  test.each([...INCOMING_CALL_GREETING_LANGUAGES])(
    "in %s keeps its language as the list writes it",
    async (language: string) => {
      const policy: IncomingCallPolicy = newPolicy(` ${language} `);

      await create(policy);

      expect(policy.greetingLanguage).toBe(language);
    },
  );

  test("with no language is English: nothing is written", async () => {
    const policy: IncomingCallPolicy = newPolicy();

    await create(policy);

    expect(policy.greetingLanguage).toBeUndefined();
  });

  test("with an empty one stores none: English", async () => {
    for (const empty of ["", "   ", null]) {
      const policy: IncomingCallPolicy = newPolicy(empty);

      await create(policy);

      expect(policy.greetingLanguage).toBeNull();
    }
  });

  test("with a language no call is spoken in is refused, saying what may be written", async () => {
    for (const language of ["fa", "DE", "de-DE", "German", 7]) {
      await expect(create(newPolicy(language))).rejects.toThrow(
        BadDataException,
      );
      await expect(create(newPolicy(language))).rejects.toThrow(
        "or leave it empty for English",
      );
    }
  });
});

describe("a policy updated", () => {
  test("to a language keeps it as the list writes it", async () => {
    const data: Record<string, unknown> = { greetingLanguage: " zh-TW" };

    await update(data);

    expect(data["greetingLanguage"]).toBe("zh-TW");
  });

  test("to none stores none: English again", async () => {
    const data: Record<string, unknown> = { greetingLanguage: "" };

    await update(data);

    expect(data["greetingLanguage"]).toBeNull();
  });

  test("that leaves its language alone does not write one", async () => {
    const data: Record<string, unknown> = {
      greetingMessage: "Welcome to Acme support.",
    };

    await update(data);

    expect(data).not.toHaveProperty("greetingLanguage");
  });

  test("to a language no call is spoken in is refused", async () => {
    await expect(update({ greetingLanguage: "xx" })).rejects.toThrow(
      'The greeting language "xx" is not one an incoming call can be spoken in.',
    );
  });
});
