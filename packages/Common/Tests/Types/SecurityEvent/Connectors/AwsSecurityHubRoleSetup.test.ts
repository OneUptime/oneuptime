import {
  AwsSecurityHubRoleSetup,
  EXAMPLE_AWS_ACCOUNT,
  getAwsSecurityHubRoleTrustPolicy,
  readAwsSecurityHubRoleSetup,
} from "../../../../Types/SecurityEvent/Connectors/AwsSecurityHubRoleSetup";
import { JSONObject } from "../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * What an AWS Security Hub connection's form is told of a role to make
 * (#14913), and the trust policy it writes of it. A policy without the
 * external id, or one that names nobody, is what this must never draw: the
 * first lets in every project on the server, the second everybody.
 */

const EXTERNAL_ID: string = "oneuptime-0123456789abcdef0123456789abcdef";
const SERVER_ACCOUNT: string = "arn:aws:iam::210987654321:root";

// The one statement of a policy's text.
function statementOf(policy: string): JSONObject {
  const parsed: JSONObject = JSON.parse(policy) as JSONObject;
  const statements: Array<JSONObject> = parsed[
    "Statement"
  ] as unknown as Array<JSONObject>;

  expect(parsed["Version"]).toBe("2012-10-17");
  expect(statements).toHaveLength(1);
  return statements[0]!;
}

describe("readAwsSecurityHubRoleSetup", () => {
  test("reads the server's answer", () => {
    expect(
      readAwsSecurityHubRoleSetup({
        isServerIdentityAllowed: true,
        externalId: EXTERNAL_ID,
        trustedPrincipalArn: SERVER_ACCOUNT,
        somethingNewer: "ignored",
      }),
    ).toEqual({
      isServerIdentityAllowed: true,
      externalId: EXTERNAL_ID,
      trustedPrincipalArn: SERVER_ACCOUNT,
    });
  });

  test("a server that keeps its identity to itself, or has none, names no account", () => {
    for (const isServerIdentityAllowed of [true, false]) {
      const setup: AwsSecurityHubRoleSetup | null = readAwsSecurityHubRoleSetup(
        { isServerIdentityAllowed, externalId: EXTERNAL_ID },
      );

      expect(setup?.isServerIdentityAllowed).toBe(isServerIdentityAllowed);
      expect(setup?.trustedPrincipalArn).toBeUndefined();
    }
  });

  test("an answer without what the form needs is none", () => {
    for (const value of [
      null,
      undefined,
      "",
      "<html>Bad gateway</html>",
      [],
      {},
      { externalId: EXTERNAL_ID },
      { isServerIdentityAllowed: true },
      { isServerIdentityAllowed: true, externalId: "" },
      { isServerIdentityAllowed: true, externalId: "  " },
      { isServerIdentityAllowed: true, externalId: 7 },
      { isServerIdentityAllowed: true, externalId: "x".repeat(2049) },
      // Text is no yes: the server says true or false.
      { isServerIdentityAllowed: "true", externalId: EXTERNAL_ID },
    ]) {
      expect(readAwsSecurityHubRoleSetup(value)).toBeNull();
    }
  });
});

describe("getAwsSecurityHubRoleTrustPolicy", () => {
  test("lets in the server's account, with the project's external id alone", () => {
    expect(
      statementOf(
        getAwsSecurityHubRoleTrustPolicy({
          externalId: EXTERNAL_ID,
          trustedPrincipalArn: SERVER_ACCOUNT,
          region: "eu-central-1",
        }),
      ),
    ).toEqual({
      Effect: "Allow",
      Principal: { AWS: SERVER_ACCOUNT },
      Action: "sts:AssumeRole",
      Condition: { StringEquals: { "sts:ExternalId": EXTERNAL_ID } },
    });
  });

  test("names the example's account for an access key, in the Region's partition", () => {
    for (const [region, partition] of [
      ["", "aws"],
      ["us-east-1", "aws"],
      ["us-gov-west-1", "aws-us-gov"],
      ["cn-north-1", "aws-cn"],
    ] as Array<[string, string]>) {
      const statement: JSONObject = statementOf(
        getAwsSecurityHubRoleTrustPolicy({ externalId: EXTERNAL_ID, region }),
      );

      expect(statement["Principal"]).toEqual({
        AWS: `arn:${partition}:iam::${EXAMPLE_AWS_ACCOUNT}:root`,
      });
      expect(statement["Condition"]).toEqual({
        StringEquals: { "sts:ExternalId": EXTERNAL_ID },
      });
    }
  });

  test("what the server names goes into the policy as text and no more", () => {
    // Whatever comes back, the policy stays one statement with its condition.
    const statement: JSONObject = statementOf(
      getAwsSecurityHubRoleTrustPolicy({
        externalId: 'x"}},"Action":"*',
        trustedPrincipalArn: SERVER_ACCOUNT,
        region: "us-east-1",
      }),
    );

    expect(statement["Action"]).toBe("sts:AssumeRole");
    expect(statement["Condition"]).toEqual({
      StringEquals: { "sts:ExternalId": 'x"}},"Action":"*' },
    });
  });
});
