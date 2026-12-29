import { getAwsPartitionOfRegion } from "../../Cloud/CloudHostLink";
import { JSONObject } from "../../JSON";

/*
 * WHAT AN AWS SECURITY HUB CONNECTION'S FORM IS TOLD TO SIGN IN WITH A ROLE
 * (#14913).
 *
 * GET /api/security-event-connection/aws-role-setup, for whoever may set a
 * connection of the project up: whether connections may sign in as the server
 * OneUptime runs on (its operator allows it, and never on OneUptime Cloud),
 * the external id OneUptime signs in to this project's roles with, and the
 * AWS account the server signs in from.
 *
 * The external id is made for the project, never typed in by one: the
 * server's identity is one for all of its projects, and a role that asks for
 * this project's id lets no other project in.
 *
 * Nothing here is a secret: a role's trust policy names all of it. It never
 * carries a key or a token.
 *
 * React-free and imports nothing heavy: the form reads it on the page.
 */

export const AWS_SECURITY_HUB_ROLE_SETUP_ROUTE: string =
  "/security-event-connection/aws-role-setup";

export interface AwsSecurityHubRoleSetup {
  // Whether a connection may sign in as the server OneUptime runs on.
  isServerIdentityAllowed: boolean;
  // The external id a role trusts this project's connections with.
  externalId: string;
  /*
   * The account a role trusts where OneUptime signs in as its own server:
   * arn:<partition>:iam::<account>:root. None when connections may not, or
   * when the server has no AWS identity.
   */
  trustedPrincipalArn?: string | undefined;
}

// The longest text read back: a principal's ARN or an id.
const MAX_TEXT_LENGTH: number = 2048;

function readText(value: unknown): string | undefined {
  return typeof value === "string" &&
    value.trim() !== "" &&
    value.length <= MAX_TEXT_LENGTH
    ? value
    : undefined;
}

/*
 * The server's answer as the form reads it, or null when it is none: the form
 * then says so, and never draws a trust policy it was not given.
 */
export function readAwsSecurityHubRoleSetup(
  value: unknown,
): AwsSecurityHubRoleSetup | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const json: JSONObject = value as JSONObject;
  const externalId: string | undefined = readText(json["externalId"]);

  if (!externalId || typeof json["isServerIdentityAllowed"] !== "boolean") {
    return null;
  }

  return {
    isServerIdentityAllowed: json["isServerIdentityAllowed"],
    externalId,
    trustedPrincipalArn: readText(json["trustedPrincipalArn"]),
  };
}

/*
 * The account AWS's own examples name. OneUptime does not know the account of
 * an access key, so the policy names this one and the form says to replace it.
 */
export const EXAMPLE_AWS_ACCOUNT: string = "123456789012";

/*
 * The trust policy to make a role with, as text to copy: it lets in the
 * account OneUptime signs in from - the server's, or the access key's - and
 * only with this project's external id.
 */
export function getAwsSecurityHubRoleTrustPolicy(data: {
  externalId: string;
  // None for a connection with an access key: the account of the key.
  trustedPrincipalArn?: string | undefined;
  region: string;
}): string {
  return JSON.stringify(
    {
      Version: "2012-10-17",
      Statement: [
        {
          Effect: "Allow",
          Principal: {
            AWS:
              data.trustedPrincipalArn ||
              `arn:${getAwsPartitionOfRegion(data.region)}:iam::${EXAMPLE_AWS_ACCOUNT}:root`,
          },
          Action: "sts:AssumeRole",
          Condition: { StringEquals: { "sts:ExternalId": data.externalId } },
        },
      ],
    },
    null,
    2,
  );
}
