import { describe, expect, test } from "@jest/globals";
import {
  AwsIamSession,
  getAwsCloudTrailEventRecord,
  getAwsEventHistoryRegion,
  getAwsIamRoleUrl,
  getAwsIamUserUrl,
} from "../../../../Server/Utils/CloudConnection/Aws/AwsIamUsers";
import {
  CloudConnectorTransport,
  CloudReadBudget,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../Server/Utils/DataSource/HttpFetch";
import AccountChangeReadBack, {
  AccountChangeFacts,
  AccountChangePolicyDocument,
  AccountChangeState,
  AccountChangeUnknownReason,
  readRecordedPolicyDocument,
} from "../../../../Server/Utils/SecurityPlaybook/AccountChangeReadBack";
import { JSONObject } from "../../../../Types/JSON";
import {
  AccountChange,
  getAttackAccountChanges,
} from "../../../../Utils/SecurityCase/AttackAccountChanges";
import { readAwsPolicyDocument } from "../../../../Utils/SecurityCase/AwsTrustPolicy";
import {
  AWS_DOCS_GAP,
  LOOKUP_EVENTS_CLI_SAMPLE_OUTPUT,
  RECORDED_ACCOUNT,
  attackInlinePolicyRecord,
  cloudTrailErrorBody,
  getInlinePolicyResponse,
  getRoleResponse,
  iamErrorBody,
  lookupEventsResponse,
  readRecordedEvent,
  recordedRoleCall,
} from "../../../Helpers/AwsIamRoleRecords";

/*
 * A POLICY LONGER THAN ONEUPTIME KEEPS OF A CLOUDTRAIL EVENT, COMPARED
 * WHOLE (#11551).
 *
 * OneUptime keeps the first 1,000 characters of each value of a CloudTrail
 * event, and so does a case's snapshot of it. The step "Undo what changed
 * on the account" holds the inline or trust policy IAM has now to the
 * document the case's events show the attack setting, so a longer one - a
 * statement appended to a long CI policy, an outside account added to a
 * long trust policy - could not be compared: the team's policy and the
 * attack's read the same for their first 1,000 characters, and the step
 * left it for a person to confirm, whatever IAM held.
 *
 * Now a document kept cut short is read whole again from the account's
 * CloudTrail event history - LookupEvents by the id of the event that set
 * it, with the read of what changed every AWS connection has - and taken
 * only when that record is the very call the case's event recorded:
 *
 *   still there   IAM holds the attack's document, read whole;
 *   undone        IAM holds another - the team's put back, though its
 *                 first 1,000 characters are the attack's;
 *   to confirm    the history no longer has the event (it keeps 90
 *                 days), AWS refused the read, the record is not that
 *                 call, or the session's reads of it are spent - never
 *                 done or undone on a document OneUptime could not read
 *                 whole.
 *
 * Each record is in AWS's own envelope (Helpers/AwsIamRoleRecords), read
 * by OneUptime's own CloudTrail parser; IAM answers as its Query API does,
 * URL-encoded, and CloudTrail's event history as LookupEvents does, each
 * record whole as a JSON string. The behaviour tests fail on the code
 * before #11551 with "Received: Unknown": it read none of them whole.
 */

const CLOUDTRAIL_LOOKUP_TARGET: string =
  "com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents";

// ---------- The policies ----------

// A document as the AWS CLI sends a file of it: pretty-printed, AWS's run of whitespace and all.
function asSent(policy: JSONObject): string {
  return JSON.stringify(policy, null, 4).replace(
    '"Version": "2012-10-17",',
    `"Version": "2012-10-17",${AWS_DOCS_GAP}`,
  );
}

function withStatement(policy: JSONObject, statement: JSONObject): JSONObject {
  return {
    ...policy,
    Statement: [...(policy["Statement"] as Array<JSONObject>), statement],
  };
}

/*
 * The role Deploy's inline policy ci-deploy, as a team writes a CI policy:
 * push the build to its buckets, read the release's parameters, roll the
 * services out, pass their task roles and write the deploy's logs - past
 * the 1,000 characters OneUptime keeps, as the CLI sends it.
 */
const TEAM_CI_DEPLOY: JSONObject = {
  Version: "2012-10-17",
  Statement: [
    {
      Sid: "PushArtifacts",
      Effect: "Allow",
      Action: ["s3:PutObject", "s3:GetObject", "s3:ListBucket"],
      Resource: [
        "arn:aws:s3:::deploy-artifacts",
        "arn:aws:s3:::deploy-artifacts/*",
        "arn:aws:s3:::deploy-artifacts-eu",
        "arn:aws:s3:::deploy-artifacts-eu/*",
      ],
    },
    {
      Sid: "ReadReleaseParameters",
      Effect: "Allow",
      Action: [
        "ssm:GetParameter",
        "ssm:GetParameters",
        "ssm:GetParametersByPath",
      ],
      Resource: "arn:aws:ssm:us-east-1:777777777777:parameter/release/*",
    },
    {
      Sid: "RollOutServices",
      Effect: "Allow",
      Action: [
        "ecs:UpdateService",
        "ecs:DescribeServices",
        "ecs:RegisterTaskDefinition",
        "ecs:DescribeTaskDefinition",
      ],
      Resource: "*",
    },
    {
      Sid: "PassTaskRoles",
      Effect: "Allow",
      Action: "iam:PassRole",
      Resource: [
        "arn:aws:iam::777777777777:role/app-task",
        "arn:aws:iam::777777777777:role/app-execution",
      ],
    },
    {
      Sid: "WriteDeployLogs",
      Effect: "Allow",
      Action: ["logs:CreateLogStream", "logs:PutLogEvents"],
      Resource: "arn:aws:logs:us-east-1:777777777777:log-group:/deploy/*",
    },
  ],
};

// What the attack appended: everything, everywhere - after the first 1,000 characters.
const ATTACK_CI_DEPLOY: JSONObject = withStatement(TEAM_CI_DEPLOY, {
  Sid: "Maintenance",
  Effect: "Allow",
  Action: "*",
  Resource: "*",
});

// The attack's PutRolePolicy, as CloudTrail recorded it.
const ATTACK_WRITE: JSONObject = attackInlinePolicyRecord({
  eventName: "PutRolePolicy",
  subject: "Deploy",
  policyName: "ci-deploy",
  policyDocument: asSent(ATTACK_CI_DEPLOY),
  eventID: "7c4e1a2b-3d5f-4a6b-8c9d-EXAMPLE51101",
});

/*
 * Bob's inline policy release-reader, long too, and the attack's
 * PutUserPolicy appending IAM's every action to it.
 */
const TEAM_RELEASE_READER: JSONObject = {
  ...TEAM_CI_DEPLOY,
  Statement: (TEAM_CI_DEPLOY["Statement"] as Array<JSONObject>).slice(0, 4),
};
const ATTACK_RELEASE_READER: JSONObject = withStatement(TEAM_RELEASE_READER, {
  Sid: "Support",
  Effect: "Allow",
  Action: "iam:*",
  Resource: "*",
});
const ATTACK_USER_WRITE: JSONObject = attackInlinePolicyRecord({
  eventName: "PutUserPolicy",
  subject: "Bob",
  policyName: "release-reader",
  policyDocument: asSent(ATTACK_RELEASE_READER),
  eventID: "9d8e7f60-1a2b-4c3d-8e9f-EXAMPLE51102",
});

/*
 * The role Deploy's trust policy as the team wrote it: its build runners,
 * ECS tasks and functions in its own account, and two of the account's
 * own roles - nobody outside 777777777777 - past 1,000 characters.
 */
const TEAM_TRUST: JSONObject = {
  Version: "2012-10-17",
  Statement: [
    {
      Sid: "BuildRunners",
      Effect: "Allow",
      Principal: {
        Service: [
          "ec2.amazonaws.com",
          "codebuild.amazonaws.com",
          "ecs-tasks.amazonaws.com",
          "lambda.amazonaws.com",
        ],
      },
      Action: "sts:AssumeRole",
      Condition: {
        StringEquals: { "aws:SourceAccount": "777777777777" },
        ArnLike: {
          "aws:SourceArn": [
            "arn:aws:codebuild:us-east-1:777777777777:project/deploy-*",
            "arn:aws:ecs:us-east-1:777777777777:task/deploy/*",
          ],
        },
      },
    },
    {
      Sid: "BreakGlass",
      Effect: "Allow",
      Principal: { AWS: "arn:aws:iam::777777777777:role/break-glass" },
      Action: "sts:AssumeRole",
      Condition: { Bool: { "aws:MultiFactorAuthPresent": "true" } },
    },
    {
      Sid: "ReleaseRunner",
      Effect: "Allow",
      Principal: { AWS: "arn:aws:iam::777777777777:role/release-runner" },
      Action: ["sts:AssumeRole", "sts:TagSession"],
      Condition: {
        StringEquals: { "sts:ExternalId": "deploy-release-runner-2026" },
      },
    },
  ],
};

// The attack's: the same, with an account outside trusted - after the first 1,000 characters.
const ATTACK_TRUST: JSONObject = withStatement(TEAM_TRUST, {
  Effect: "Allow",
  Principal: { AWS: "arn:aws:iam::444455556666:root" },
  Action: "sts:AssumeRole",
});

const ATTACK_TRUST_WRITE: JSONObject = recordedRoleCall({
  eventName: "UpdateAssumeRolePolicy",
  requestParameters: {
    policyDocument: asSent(ATTACK_TRUST),
    roleName: "Deploy",
  },
  eventID: "2f3a4b5c-6d7e-4f80-9a1b-EXAMPLE51103",
});

// What a role answers GetRole with when no trust policy is asked of it.
const EC2_TRUST: JSONObject = {
  Version: "2012-10-17",
  Statement: [
    {
      Effect: "Allow",
      Principal: { Service: "ec2.amazonaws.com" },
      Action: "sts:AssumeRole",
    },
  ],
};

// ---------- A fake account: IAM, and CloudTrail's event history ----------

interface FakeRole {
  trustPolicy?: JSONObject | string | undefined;
  inlinePolicies?: Record<string, JSONObject | string> | undefined;
}

interface FakeUser {
  inlinePolicies: Record<string, JSONObject | string>;
}

interface FakeAccount {
  roles?: Record<string, FakeRole> | undefined;
  users?: Record<string, FakeUser> | undefined;
  // The account's CloudTrail event history, by Region: each record whole, as CloudTrail keeps it.
  history?: Record<string, Array<JSONObject>> | undefined;
  // LookupEvents refused, as AWS answers a role that may not call it.
  isHistoryRefused?: boolean | undefined;
  // LookupEvents failing on AWS's side: a 500 every time.
  isHistoryFailing?: boolean | undefined;
}

interface FakeLookup {
  host: string;
  target: string;
  body: JSONObject;
}

interface FakeRequests {
  iam: Array<URLSearchParams>;
  lookups: Array<FakeLookup>;
}

function newRequests(): FakeRequests {
  return { iam: [], lookups: [] };
}

function answer(statusCode: number, bodyText: string): DataSourceHttpResponse {
  let bodyJson: unknown = undefined;

  try {
    bodyJson = JSON.parse(bodyText);
  } catch {
    bodyJson = undefined;
  }

  return { statusCode, bodyText, bodyJson, headers: {} };
}

function listXml(action: string, result: string): string {
  return `<${action}Response xmlns="https://iam.amazonaws.com/doc/2010-05-08/"><${action}Result>${result}</${action}Result><ResponseMetadata><RequestId>1</RequestId></ResponseMetadata></${action}Response>`;
}

function answerIam(
  account: FakeAccount,
  form: URLSearchParams,
): DataSourceHttpResponse {
  const action: string = form.get("Action") || "";
  const roleName: string | null = form.get("RoleName");
  const userName: string | null = form.get("UserName");
  const name: string = roleName ?? userName ?? "";
  const role: FakeRole | undefined =
    roleName !== null ? account.roles?.[roleName] : undefined;
  const user: FakeUser | undefined =
    userName !== null ? account.users?.[userName] : undefined;
  const policies: Record<string, JSONObject | string> =
    role?.inlinePolicies || user?.inlinePolicies || {};

  if (!role && !user) {
    return answer(
      404,
      iamErrorBody(
        "NoSuchEntity",
        `The ${roleName !== null ? "role" : "user"} with name ${name} cannot be found.`,
      ),
    );
  }

  switch (action) {
    case "GetRole":
      return answer(
        200,
        getRoleResponse({
          accountId: RECORDED_ACCOUNT,
          roleName: name,
          roleId: "AROADEPLOYEXAMPLE",
          trustPolicy: role?.trustPolicy || EC2_TRUST,
        }),
      );
    case "GetUser":
      return answer(
        200,
        listXml(
          action,
          `<User><Path>/</Path><UserName>${name}</UserName><UserId>AIDAEXAMPLE</UserId><Arn>arn:aws:iam::${RECORDED_ACCOUNT}:user/${name}</Arn><CreateDate>2026-01-01T00:00:00Z</CreateDate></User>`,
        ),
      );
    case "ListRolePolicies":
    case "ListUserPolicies":
      return answer(
        200,
        listXml(
          action,
          `<PolicyNames>${Object.keys(policies)
            .map((policy: string): string => {
              return `<member>${policy}</member>`;
            })
            .join("")}</PolicyNames><IsTruncated>false</IsTruncated>`,
        ),
      );
    case "GetRolePolicy":
    case "GetUserPolicy": {
      const policyName: string = form.get("PolicyName") || "";
      const document: JSONObject | string | undefined = policies[policyName];

      if (document === undefined) {
        return answer(
          404,
          iamErrorBody(
            "NoSuchEntity",
            `The policy with name ${policyName} cannot be found.`,
          ),
        );
      }

      return answer(
        200,
        getInlinePolicyResponse({
          action,
          subject: name,
          policyName,
          document,
        }),
      );
    }
    default:
      throw new Error(`the fake does not answer iam:${action}`);
  }
}

function fakeAccount(
  account: FakeAccount,
  requests: FakeRequests = newRequests(),
): CloudConnectorTransport {
  return async (
    request: DataSourceHttpRequest,
  ): Promise<DataSourceHttpResponse> => {
    const url: URL = new URL(request.url);

    if (request.method !== "POST") {
      throw new Error(`not a read OneUptime makes: ${request.method}`);
    }

    if (url.hostname === "iam.amazonaws.com") {
      const form: URLSearchParams = new URLSearchParams(String(request.body));

      requests.iam.push(form);

      return answerIam(account, form);
    }

    const cloudTrail: RegExpMatchArray | null = url.hostname.match(
      /^cloudtrail\.([a-z0-9-]+)\.amazonaws\.com$/,
    );
    const target: string = request.headers?.["X-Amz-Target"] || "";

    if (!cloudTrail || target !== CLOUDTRAIL_LOOKUP_TARGET) {
      throw new Error(`not an endpoint the fake answers: ${request.url}`);
    }

    const body: JSONObject = JSON.parse(String(request.body)) as JSONObject;

    requests.lookups.push({ host: url.hostname, target, body });

    if (account.isHistoryRefused) {
      return answer(
        400,
        cloudTrailErrorBody(
          "AccessDeniedException",
          `User: arn:aws:sts::${RECORDED_ACCOUNT}:assumed-role/OneUptimeReadOnly-1a2b3c4d/session is not authorized to perform: cloudtrail:LookupEvents because no identity-based policy allows the cloudtrail:LookupEvents action`,
        ),
      );
    }

    if (account.isHistoryFailing) {
      return answer(
        500,
        cloudTrailErrorBody(
          "InternalFailure",
          "The request processing has failed because of an unknown error.",
        ),
      );
    }

    const attributes: Array<JSONObject> = (body["LookupAttributes"] ||
      []) as Array<JSONObject>;
    const eventId: string =
      attributes[0]?.["AttributeKey"] === "EventId"
        ? String(attributes[0]?.["AttributeValue"] || "")
        : "";

    return answer(
      200,
      JSON.stringify(
        lookupEventsResponse(
          (account.history?.[cloudTrail[1]!] || []).filter(
            (record: JSONObject): boolean => {
              return record["eventID"] === eventId;
            },
          ),
        ),
      ),
    );
  };
}

/*
 * A session into the recorded account, with `eventHistoryRequests` reads
 * of its event history - none for a session that reads no history.
 */
function session(
  transport: CloudConnectorTransport,
  eventHistoryRequests: number | null = 10,
): AwsIamSession {
  return {
    transport,
    credentials: {
      accessKeyId: "ASIAEXAMPLE",
      secretAccessKey: "secret",
      sessionToken: "token",
    },
    budget: new CloudReadBudget({ maxRequests: 50, maxDurationMs: 60_000 }),
    ...(eventHistoryRequests === null
      ? {}
      : {
          eventHistoryBudget: new CloudReadBudget({
            maxRequests: eventHistoryRequests,
            maxDurationMs: 60_000,
          }),
        }),
    now: (): Date => {
      return new Date("2026-11-28T12:00:00.000Z");
    },
    sleep: async (): Promise<void> => {
      // No waiting between tries in a test.
    },
    partition: "aws",
    accountId: RECORDED_ACCOUNT,
    subject: "The role",
  };
}

// The change a case reads from recorded CloudTrail records, as its step does.
function changeOf(...records: Array<JSONObject>): AccountChange {
  const changes: Array<AccountChange> = getAttackAccountChanges({
    matches: null,
    keptEvents: records.map(readRecordedEvent),
  });

  expect(changes).toHaveLength(1);

  return changes[0]!;
}

async function readBack(
  change: AccountChange,
  account: FakeAccount,
  options: {
    requests?: FakeRequests | undefined;
    eventHistoryRequests?: number | null | undefined;
  } = {},
): Promise<AccountChangeFacts> {
  return await AccountChangeReadBack.readInAws({
    session: session(
      fakeAccount(account, options.requests),
      options.eventHistoryRequests === undefined
        ? 10
        : options.eventHistoryRequests,
    ),
    change,
  });
}

// The role Deploy, its ci-deploy now `now`, and an event history of `history`.
function deployRole(
  now: JSONObject | string,
  history: Array<JSONObject> = [ATTACK_WRITE],
): FakeAccount {
  return {
    roles: { Deploy: { inlinePolicies: { "ci-deploy": now } } },
    history: { "us-east-1": history },
  };
}

const DEPLOY_URL: string = getAwsIamRoleUrl("aws", "Deploy");

// What a person is asked to confirm: OneUptime could not compare the document.
const CANNOT_COMPARE: AccountChangeFacts = {
  provider: "AWS",
  state: AccountChangeState.Unknown,
  reason: AccountChangeUnknownReason.CannotTellWhich,
  url: DEPLOY_URL,
  policyDocument: AccountChangePolicyDocument.NotComparable,
};

describe("the case keeps 1,000 characters of a longer policy", () => {
  test("the team's ci-deploy and the attack's read the same for their first 1,000 characters: kept, they cannot be told apart", () => {
    const team: string = asSent(TEAM_CI_DEPLOY);
    const attack: string = asSent(ATTACK_CI_DEPLOY);
    const change: AccountChange = changeOf(ATTACK_WRITE);
    const kept: string = change.policyDocuments[0]!;

    expect(team.length).toBeGreaterThan(1000);
    expect(attack.length).toBeGreaterThan(team.length);
    expect(team.slice(0, 1000)).toBe(attack.slice(0, 1000));
    // What the case keeps is the start of both, and no policy on its own.
    expect(kept.length).toBeLessThanOrEqual(1000);
    expect(attack.startsWith(kept)).toBe(true);
    expect(team.startsWith(kept)).toBe(true);
    expect(readAwsPolicyDocument(kept)).toBeNull();
    // With the event that set it, to read it whole again by.
    expect(change.policyDocumentEvents).toEqual([
      { eventId: "7c4e1a2b-3d5f-4a6b-8c9d-EXAMPLE51101", region: "us-east-1" },
    ]);
  });

  test("so does a long trust policy and the attack's, whose outside account comes after them", () => {
    expect(asSent(TEAM_TRUST).length).toBeGreaterThan(1000);
    expect(asSent(TEAM_TRUST).slice(0, 1000)).toBe(
      asSent(ATTACK_TRUST).slice(0, 1000),
    );
    expect(asSent(ATTACK_TRUST).indexOf("444455556666")).toBeGreaterThan(1000);
    expect(
      readAwsPolicyDocument(changeOf(ATTACK_TRUST_WRITE).policyDocuments[0]),
    ).toBeNull();
  });
});

/*
 * #11551's verdicts, read whole. On the code before it each of these is
 * "Received: Unknown" - the document was cut, so the step could tell
 * neither.
 */
describe("a policy the attack wrote past 1,000 characters, read whole from the account's event history (#11551)", () => {
  test("still rewritten: still there, its role's page linked", async () => {
    expect(
      await readBack(changeOf(ATTACK_WRITE), deployRole(ATTACK_CI_DEPLOY)),
    ).toEqual({
      provider: "AWS",
      state: AccountChangeState.StillThere,
      url: DEPLOY_URL,
      policyDocument: AccountChangePolicyDocument.Attack,
    });
  });

  test("still rewritten, however IAM writes it back: compact, its statements in another order", async () => {
    const reordered: JSONObject = {
      Version: "2012-10-17",
      Statement: [
        ...(ATTACK_CI_DEPLOY["Statement"] as Array<JSONObject>),
      ].reverse(),
    };

    expect(
      (
        await readBack(
          changeOf(ATTACK_WRITE),
          deployRole(JSON.stringify(reordered)),
        )
      ).state,
    ).toBe(AccountChangeState.StillThere);
  });

  test("the team's policy put back: undone, though its first 1,000 characters are the attack's", async () => {
    expect(
      await readBack(changeOf(ATTACK_WRITE), deployRole(TEAM_CI_DEPLOY)),
    ).toEqual({
      provider: "AWS",
      state: AccountChangeState.Undone,
      url: DEPLOY_URL,
      policyDocument: AccountChangePolicyDocument.Changed,
    });
  });

  test("narrowed further by a person: undone too, the attack's document is gone", async () => {
    const narrowed: JSONObject = {
      ...TEAM_CI_DEPLOY,
      Statement: (TEAM_CI_DEPLOY["Statement"] as Array<JSONObject>).slice(0, 2),
    };

    expect(
      (await readBack(changeOf(ATTACK_WRITE), deployRole(narrowed))).state,
    ).toBe(AccountChangeState.Undone);
  });

  test("a user's: Bob's long release-reader still rewritten is still there, and put back is undone", async () => {
    const change: AccountChange = changeOf(ATTACK_USER_WRITE);
    const bob: (now: JSONObject) => FakeAccount = (
      now: JSONObject,
    ): FakeAccount => {
      return {
        users: { Bob: { inlinePolicies: { "release-reader": now } } },
        history: { "us-east-1": [ATTACK_USER_WRITE] },
      };
    };

    expect(asSent(ATTACK_RELEASE_READER).slice(0, 1000)).toBe(
      asSent(TEAM_RELEASE_READER).slice(0, 1000),
    );
    expect(await readBack(change, bob(ATTACK_RELEASE_READER))).toEqual({
      provider: "AWS",
      state: AccountChangeState.StillThere,
      url: getAwsIamUserUrl("aws", "Bob"),
      policyDocument: AccountChangePolicyDocument.Attack,
    });
    expect(await readBack(change, bob(TEAM_RELEASE_READER))).toEqual({
      provider: "AWS",
      state: AccountChangeState.Undone,
      url: getAwsIamUserUrl("aws", "Bob"),
      policyDocument: AccountChangePolicyDocument.Changed,
    });
  });

  test("a trust policy still as the attack set it: still there, naming the account outside it trusts", async () => {
    expect(
      await readBack(changeOf(ATTACK_TRUST_WRITE), {
        roles: { Deploy: { trustPolicy: ATTACK_TRUST } },
        history: { "us-east-1": [ATTACK_TRUST_WRITE] },
      }),
    ).toEqual({
      provider: "AWS",
      state: AccountChangeState.StillThere,
      url: DEPLOY_URL,
      trusted: ["444455556666"],
    });
  });

  test("the team's trust policy put back: undone, the account outside it let in is gone", async () => {
    expect(
      await readBack(changeOf(ATTACK_TRUST_WRITE), {
        roles: { Deploy: { trustPolicy: TEAM_TRUST } },
        history: { "us-east-1": [ATTACK_TRUST_WRITE] },
      }),
    ).toEqual({
      provider: "AWS",
      state: AccountChangeState.Undone,
      url: DEPLOY_URL,
    });
  });
});

describe("what OneUptime cannot read whole is a person's to confirm, never done or undone", () => {
  test("the event history no longer has the event - CloudTrail keeps 90 days - whatever IAM holds", async () => {
    for (const now of [TEAM_CI_DEPLOY, ATTACK_CI_DEPLOY]) {
      expect({
        now: now === TEAM_CI_DEPLOY ? "team" : "attack",
        facts: await readBack(changeOf(ATTACK_WRITE), deployRole(now, [])),
      }).toEqual({
        now: now === TEAM_CI_DEPLOY ? "team" : "attack",
        facts: CANNOT_COMPARE,
      });
    }
  });

  test("a trust policy the history no longer has names whom the role lets in now, for the person to check", async () => {
    expect(
      await readBack(changeOf(ATTACK_TRUST_WRITE), {
        roles: { Deploy: { trustPolicy: ATTACK_TRUST } },
        history: {},
      }),
    ).toEqual({
      provider: "AWS",
      state: AccountChangeState.Unknown,
      reason: AccountChangeUnknownReason.CannotTellWhich,
      url: DEPLOY_URL,
      trusted: ["444455556666"],
    });
    expect(
      (
        await readBack(changeOf(ATTACK_TRUST_WRITE), {
          roles: { Deploy: { trustPolicy: TEAM_TRUST } },
          history: {},
        })
      ).state,
    ).toBe(AccountChangeState.Unknown);
  });

  test("AWS refused the event history's read: the IAM reads answer, the policy is yours to confirm, and nothing more is asked of the history", async () => {
    const requests: FakeRequests = newRequests();

    expect(
      await readBack(
        changeOf(ATTACK_WRITE),
        { ...deployRole(TEAM_CI_DEPLOY), isHistoryRefused: true },
        { requests },
      ),
    ).toEqual(CANNOT_COMPARE);
    expect(requests.lookups).toHaveLength(1);
  });

  test.each<[string, (record: JSONObject) => JSONObject]>([
    [
      "another policy of the role",
      (record: JSONObject): JSONObject => {
        return {
          ...record,
          requestParameters: {
            ...(record["requestParameters"] as JSONObject),
            policyName: "ci-other",
          },
        };
      },
    ],
    [
      "the same policy of another role",
      (record: JSONObject): JSONObject => {
        return {
          ...record,
          requestParameters: {
            ...(record["requestParameters"] as JSONObject),
            roleName: "Deployer",
          },
        };
      },
    ],
    [
      "a call in another account",
      (record: JSONObject): JSONObject => {
        return { ...record, recipientAccountId: "111122223333" };
      },
    ],
    [
      "a call AWS refused",
      (record: JSONObject): JSONObject => {
        return {
          ...record,
          errorCode: "AccessDenied",
          errorMessage: "User is not authorized to perform: iam:PutRolePolicy",
        };
      },
    ],
    [
      "another call",
      (record: JSONObject): JSONObject => {
        return { ...record, eventName: "UpdateAssumeRolePolicy" };
      },
    ],
    [
      "a call to another service",
      (record: JSONObject): JSONObject => {
        return { ...record, eventSource: "sts.amazonaws.com" };
      },
    ],
    [
      "a document that does not begin with what OneUptime kept",
      (record: JSONObject): JSONObject => {
        return {
          ...record,
          requestParameters: {
            ...(record["requestParameters"] as JSONObject),
            policyDocument: JSON.stringify(TEAM_CI_DEPLOY),
          },
        };
      },
    ],
    [
      "a document that is no policy",
      (record: JSONObject): JSONObject => {
        return {
          ...record,
          requestParameters: {
            ...(record["requestParameters"] as JSONObject),
            policyDocument: `${asSent(ATTACK_CI_DEPLOY)}}`,
          },
        };
      },
    ],
  ])(
    "a record that is not the call the case recorded is never read in its place: %s",
    async (_: string, change: (record: JSONObject) => JSONObject) => {
      // The team's policy is back: read in its place, the record would make it undone.
      expect(
        await readBack(
          changeOf(ATTACK_WRITE),
          deployRole(TEAM_CI_DEPLOY, [change(ATTACK_WRITE)]),
        ),
      ).toEqual(CANNOT_COMPARE);
    },
  );

  test("a session that reads no event history asks it nothing", async () => {
    const requests: FakeRequests = newRequests();

    expect(
      await readBack(changeOf(ATTACK_WRITE), deployRole(TEAM_CI_DEPLOY), {
        requests,
        eventHistoryRequests: null,
      }),
    ).toEqual(CANNOT_COMPARE);
    expect(requests.lookups).toEqual([]);
  });

  test("the reads a case makes of the history spent: the document stays cut, and the IAM reads still answer", async () => {
    const requests: FakeRequests = newRequests();

    expect(
      await readBack(changeOf(ATTACK_WRITE), deployRole(TEAM_CI_DEPLOY), {
        requests,
        eventHistoryRequests: 0,
      }),
    ).toEqual(CANNOT_COMPARE);
    expect(requests.lookups).toEqual([]);
    expect(
      requests.iam.map((form: URLSearchParams): string => {
        return form.get("Action") || "";
      }),
    ).toEqual(["GetRole", "ListRolePolicies", "GetRolePolicy"]);
  });

  test("a read the event history fails at is thrown, never taken as undone", async () => {
    await expect(
      readBack(changeOf(ATTACK_WRITE), {
        ...deployRole(TEAM_CI_DEPLOY),
        isHistoryFailing: true,
      }),
    ).rejects.toThrow();
  });
});

describe("two documents alike in their first 1,000 characters are two writes (#11551)", () => {
  // The attack wrote ci-deploy twice, a statement of its own appended each time.
  const FIRST: JSONObject = withStatement(TEAM_CI_DEPLOY, {
    Sid: "Maintenance",
    Effect: "Allow",
    Action: "iam:*",
    Resource: "*",
  });
  const FIRST_WRITE: JSONObject = attackInlinePolicyRecord({
    eventName: "PutRolePolicy",
    subject: "Deploy",
    policyName: "ci-deploy",
    policyDocument: asSent(FIRST),
    eventID: "1a1a1a1a-2b2b-4c3c-8d4d-EXAMPLE51104",
    eventTime: "2023-07-19T21:29:12Z",
  });
  const SECOND_WRITE: JSONObject = attackInlinePolicyRecord({
    eventName: "PutRolePolicy",
    subject: "Deploy",
    policyName: "ci-deploy",
    policyDocument: asSent(ATTACK_CI_DEPLOY),
    eventID: "2b2b2b2b-3c3c-4d4d-8e5e-EXAMPLE51105",
    eventTime: "2023-07-19T21:40:00Z",
  });
  const twice: () => AccountChange = (): AccountChange => {
    return changeOf(SECOND_WRITE, FIRST_WRITE);
  };

  test("each is kept, oldest first, with its own event", () => {
    expect(asSent(FIRST).slice(0, 1000)).toBe(
      asSent(ATTACK_CI_DEPLOY).slice(0, 1000),
    );
    expect(twice().policyDocumentEvents).toEqual([
      { eventId: "1a1a1a1a-2b2b-4c3c-8d4d-EXAMPLE51104", region: "us-east-1" },
      { eventId: "2b2b2b2b-3c3c-4d4d-8e5e-EXAMPLE51105", region: "us-east-1" },
    ]);
  });

  test("back to the attack's first: a person's to confirm, never undone - one kept for both would have read it undone", async () => {
    expect(
      await readBack(twice(), deployRole(FIRST, [FIRST_WRITE, SECOND_WRITE])),
    ).toEqual({
      ...CANNOT_COMPARE,
      policyDocument: AccountChangePolicyDocument.Earlier,
    });
  });

  test("still the attack's last: still there; neither of them: undone", async () => {
    expect(
      (
        await readBack(
          twice(),
          deployRole(ATTACK_CI_DEPLOY, [FIRST_WRITE, SECOND_WRITE]),
        )
      ).state,
    ).toBe(AccountChangeState.StillThere);
    expect(
      (
        await readBack(
          twice(),
          deployRole(TEAM_CI_DEPLOY, [FIRST_WRITE, SECOND_WRITE]),
        )
      ).state,
    ).toBe(AccountChangeState.Undone);
  });

  test("the attack's first gone from the history: never undone, the team's put back or not", async () => {
    expect(
      await readBack(twice(), deployRole(TEAM_CI_DEPLOY, [SECOND_WRITE])),
    ).toEqual(CANNOT_COMPARE);
  });
});

describe("what it asks of AWS", () => {
  test("for a document cut short, one lookup by the id of the event that set it, in the Region its record names - and nothing that writes", async () => {
    const requests: FakeRequests = newRequests();

    await readBack(changeOf(ATTACK_WRITE), deployRole(TEAM_CI_DEPLOY), {
      requests,
    });

    expect(
      requests.iam.map((form: URLSearchParams): string => {
        return form.get("Action") || "";
      }),
    ).toEqual(["GetRole", "ListRolePolicies", "GetRolePolicy"]);
    expect(requests.lookups).toEqual([
      {
        host: "cloudtrail.us-east-1.amazonaws.com",
        target: CLOUDTRAIL_LOOKUP_TARGET,
        body: {
          LookupAttributes: [
            {
              AttributeKey: "EventId",
              AttributeValue: "7c4e1a2b-3d5f-4a6b-8c9d-EXAMPLE51101",
            },
          ],
        },
      },
    ]);
  });

  test("a whole document is never looked up", async () => {
    const requests: FakeRequests = newRequests();
    const short: JSONObject = attackInlinePolicyRecord({
      eventName: "PutRolePolicy",
      subject: "Deploy",
      policyName: "ci-deploy",
      policyDocument: JSON.stringify({
        Version: "2012-10-17",
        Statement: { Effect: "Allow", Action: "*", Resource: "*" },
      }),
      eventID: "3c3c3c3c-4d4d-4e5e-8f6f-EXAMPLE51106",
    });

    await readBack(changeOf(short), deployRole(TEAM_CI_DEPLOY, [short]), {
      requests,
    });

    expect(requests.lookups).toEqual([]);
  });

  test("nothing is looked up when what IAM holds is no policy: there is nothing to compare it with", async () => {
    const requests: FakeRequests = newRequests();

    expect(
      await readBack(changeOf(ATTACK_WRITE), deployRole("not a policy"), {
        requests,
      }),
    ).toEqual(CANNOT_COMPARE);
    expect(requests.lookups).toEqual([]);
  });

  test("nothing is looked up for a policy that is gone: its list says so", async () => {
    const requests: FakeRequests = newRequests();

    expect(
      (
        await readBack(
          changeOf(ATTACK_WRITE),
          { roles: { Deploy: { inlinePolicies: {} } } },
          { requests },
        )
      ).state,
    ).toBe(AccountChangeState.Undone);
    expect(requests.lookups).toEqual([]);
  });

  test("the attack's last document is looked up first, and the lookups stop at the first refusal", async () => {
    const first: JSONObject = attackInlinePolicyRecord({
      eventName: "PutRolePolicy",
      subject: "Deploy",
      policyName: "ci-deploy",
      policyDocument: asSent(
        withStatement(TEAM_CI_DEPLOY, {
          Effect: "Allow",
          Action: "iam:*",
          Resource: "*",
        }),
      ),
      eventID: "4d4d4d4d-5e5e-4f6f-8a7a-EXAMPLE51107",
      eventTime: "2023-07-19T21:20:00Z",
    });
    const requests: FakeRequests = newRequests();

    await readBack(
      changeOf(first, ATTACK_WRITE),
      { ...deployRole(TEAM_CI_DEPLOY), isHistoryRefused: true },
      { requests },
    );

    expect(
      requests.lookups.map((lookup: FakeLookup): unknown => {
        return ((lookup.body["LookupAttributes"] as Array<JSONObject>)[0] ||
          {})["AttributeValue"];
      }),
    ).toEqual(["7c4e1a2b-3d5f-4a6b-8c9d-EXAMPLE51101"]);
  });

  test("a GovCloud call is looked up in its own Region; a Region of no partition the session reads, in the one IAM's calls are recorded in", () => {
    expect(getAwsEventHistoryRegion({ partition: "aws" }, "us-east-1")).toBe(
      "us-east-1",
    );
    expect(getAwsEventHistoryRegion({ partition: "aws" }, "eu-west-1")).toBe(
      "eu-west-1",
    );
    expect(
      getAwsEventHistoryRegion({ partition: "aws-us-gov" }, "us-gov-west-1"),
    ).toBe("us-gov-west-1");
    // Another partition's Region, none, or no Region at all: where IAM's calls are recorded.
    expect(getAwsEventHistoryRegion({ partition: "aws" }, "cn-north-1")).toBe(
      "us-east-1",
    );
    expect(getAwsEventHistoryRegion({ partition: "aws" }, "")).toBe(
      "us-east-1",
    );
    expect(
      getAwsEventHistoryRegion({ partition: "aws" }, "us-east-1.example.com"),
    ).toBe("us-east-1");
    expect(getAwsEventHistoryRegion({ partition: "aws-us-gov" }, "")).toBe(
      "us-gov-west-1",
    );
    expect(getAwsEventHistoryRegion({ partition: "aws-cn" }, "")).toBe(
      "cn-north-1",
    );
  });

  test("reads the AWS CLI Reference's own lookup-events answer: the event's record, whole", async () => {
    const hosts: Array<string> = [];
    const record: JSONObject | null = await getAwsCloudTrailEventRecord(
      session(
        async (
          request: DataSourceHttpRequest,
        ): Promise<DataSourceHttpResponse> => {
          hosts.push(new URL(request.url).hostname);

          return answer(200, JSON.stringify(LOOKUP_EVENTS_CLI_SAMPLE_OUTPUT));
        },
      ),
      { eventId: "a1b2c3d4-5678-90ab-cdef-EXAMPLE11111", region: "us-west-2" },
    );

    expect(hosts).toEqual(["cloudtrail.us-west-2.amazonaws.com"]);
    expect(record).toMatchObject({
      eventID: "a1b2c3d4-5678-90ab-cdef-EXAMPLE11111",
      eventSource: "signin.amazonaws.com",
      eventName: "ConsoleLogin",
      recipientAccountId: "123456789012",
      responseElements: { ConsoleLogin: "Success" },
    });
  });

  test("an answer with no such event, or only another, holds no record; an id that is no id is never asked", async () => {
    const asked: Array<string> = [];
    const transport: CloudConnectorTransport = async (
      request: DataSourceHttpRequest,
    ): Promise<DataSourceHttpResponse> => {
      asked.push(String(request.body));

      return answer(200, JSON.stringify(LOOKUP_EVENTS_CLI_SAMPLE_OUTPUT));
    };

    expect(
      await getAwsCloudTrailEventRecord(session(transport), {
        eventId: "ffffffff-5678-90ab-cdef-EXAMPLE99999",
        region: "us-west-2",
      }),
    ).toBeNull();
    expect(
      await getAwsCloudTrailEventRecord(
        session(async (): Promise<DataSourceHttpResponse> => {
          return answer(200, JSON.stringify({ Events: [] }));
        }),
        { eventId: "a1b2c3d4-5678-90ab-cdef-EXAMPLE11111", region: "" },
      ),
    ).toBeNull();
    expect(asked).toHaveLength(1);

    for (const eventId of ["", "../../root", "a b", "x".repeat(200)]) {
      expect(
        await getAwsCloudTrailEventRecord(session(transport), {
          eventId,
          region: "us-east-1",
        }),
      ).toBeNull();
    }

    expect(asked).toHaveLength(1);
  });
});

describe("readRecordedPolicyDocument: only the very call the case recorded", () => {
  const change: AccountChange = changeOf(ATTACK_WRITE);
  const kept: string = change.policyDocuments[0]!;
  const eventId: string = "7c4e1a2b-3d5f-4a6b-8c9d-EXAMPLE51101";
  const read: (record: JSONObject, id?: string) => string | null = (
    record: JSONObject,
    id: string = eventId,
  ): string | null => {
    return readRecordedPolicyDocument({ record, change, eventId: id, kept });
  };

  test("the attack's own record gives its document whole", () => {
    expect(read(ATTACK_WRITE)).toBe(asSent(ATTACK_CI_DEPLOY));
  });

  test("names are IAM's, case aside", () => {
    expect(
      read({
        ...ATTACK_WRITE,
        requestParameters: {
          ...(ATTACK_WRITE["requestParameters"] as JSONObject),
          roleName: "deploy",
          policyName: "CI-Deploy",
        },
      }),
    ).toBe(asSent(ATTACK_CI_DEPLOY));
  });

  test("another event's id, or none, gives nothing", () => {
    expect(read(ATTACK_WRITE, "8f8f8f8f-0000-4000-8000-EXAMPLE00000")).toBe(
      null,
    );
    expect(read(ATTACK_WRITE, "")).toBeNull();
    expect(read({ ...ATTACK_WRITE, eventID: undefined } as JSONObject)).toBe(
      null,
    );
  });

  test("a trust policy's record is a role's call with no policy name", () => {
    const trust: AccountChange = changeOf(ATTACK_TRUST_WRITE);

    expect(
      readRecordedPolicyDocument({
        record: ATTACK_TRUST_WRITE,
        change: trust,
        eventId: "2f3a4b5c-6d7e-4f80-9a1b-EXAMPLE51103",
        kept: trust.policyDocuments[0]!,
      }),
    ).toBe(asSent(ATTACK_TRUST));
    // A user's call is no role's.
    expect(
      readRecordedPolicyDocument({
        record: ATTACK_USER_WRITE,
        change,
        eventId: "9d8e7f60-1a2b-4c3d-8e9f-EXAMPLE51102",
        kept,
      }),
    ).toBeNull();
  });
});
