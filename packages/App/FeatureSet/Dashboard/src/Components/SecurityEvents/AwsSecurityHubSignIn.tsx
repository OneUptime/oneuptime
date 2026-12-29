import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { isAwsRoleArn } from "Common/Types/Cloud/AwsRoleArn";
import { JSONObject } from "Common/Types/JSON";
import {
  AWS_SECURITY_HUB_ROLE_SETUP_ROUTE,
  AwsSecurityHubRoleSetup,
  getAwsSecurityHubRoleTrustPolicy,
  readAwsSecurityHubRoleSetup,
} from "Common/Types/SecurityEvent/Connectors/AwsSecurityHubRoleSetup";
import {
  AWS_REGION_KEY,
  AWS_ROLE_ARN_KEY,
  AWS_SIGN_IN_AS_SERVER,
  AWS_SIGN_IN_METHOD_KEY,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import AwsRoleSetupFold, {
  AWS_ROLE_SETUP_UNREADABLE,
} from "../Connections/AwsRoleSetupFold";
import React, { ReactElement, useEffect, useState } from "react";

/*
 * HOW AN AWS SECURITY HUB CONNECTION SIGNS IN, ON ITS FORM (#14913).
 *
 * With an access key, or as the server OneUptime runs on, which holds no key.
 * The second is asked about only where whoever runs the server allows it
 * (SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY, never on OneUptime
 * Cloud), so most people are never asked how: the form asks the server once
 * it is about AWS (useAwsSecurityHubRoleSetup).
 *
 * Either can go on to an IAM role, whose field shows what to make the role
 * with: this project's external id and a trust policy to copy.
 */

// The page of the docs that says how to make the role, below /docs.
export const AWS_SECURITY_HUB_DOCS_PATH: string =
  "/integrations/aws-security-hub";

export const AWS_SERVER_IDENTITY_NOT_ALLOWED: string = translationKey(
  "This OneUptime does not let connections sign in with the server's AWS identity. Choose an access key, or ask whoever runs this OneUptime to allow it.",
);

export const AWS_SERVER_IDENTITY_MISSING: string = translationKey(
  "This server has no AWS identity that works. Ask whoever runs this OneUptime to give it one, such as an IAM role for its pod or its instance.",
);

export const AWS_ROLE_SETUP_FOR_THE_SERVER: string = translationKey(
  "Create the role with this trust policy and allow it securityhub:GetFindings. This server's own AWS identity has to be allowed sts:AssumeRole on it.",
);

export const AWS_ROLE_SETUP_FOR_AN_ACCESS_KEY: string = translationKey(
  "Create the role with this trust policy, with the AWS account of your access key in place of 123456789012, and allow it securityhub:GetFindings. The access key's user has to be allowed sts:AssumeRole on it.",
);

export const AWS_ROLE_ARN_INVALID: string = translationKey(
  "Enter the ARN of an IAM role, such as arn:aws:iam::123456789012:role/OneUptimeSecurityHub.",
);

// What this server's connections to AWS may sign in with; throws what failed.
export async function getAwsSecurityHubRoleSetup(): Promise<AwsSecurityHubRoleSetup> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(AWS_SECURITY_HUB_ROLE_SETUP_ROUTE),
      // The project to answer for: a custom route is sent no tenant otherwise.
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  const setup: AwsSecurityHubRoleSetup | null = readAwsSecurityHubRoleSetup(
    response.data,
  );

  if (!setup) {
    throw new Error(AWS_ROLE_SETUP_UNREADABLE);
  }

  return setup;
}

// What the server answered: neither while it is asked, or before it is.
export interface AwsRoleSetupAnswer {
  setup?: AwsSecurityHubRoleSetup | undefined;
  // Why it could not be read.
  error?: string | undefined;
}

// Asks the server once, when a form is about AWS.
export function useAwsSecurityHubRoleSetup(
  isNeeded: boolean,
): AwsRoleSetupAnswer {
  const [answer, setAnswer] = useState<AwsRoleSetupAnswer>({});

  useEffect(() => {
    if (!isNeeded || answer.setup) {
      return undefined;
    }

    let isCurrent: boolean = true;

    getAwsSecurityHubRoleSetup()
      .then((setup: AwsSecurityHubRoleSetup) => {
        if (isCurrent) {
          setAnswer({ setup });
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setAnswer({ error: API.getFriendlyMessage(err) });
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [isNeeded]);

  return answer;
}

// Whether a connection's settings, saved or on a form, sign in as the server.
export function signsInAsTheServer(
  config: JSONObject | null | undefined,
): boolean {
  return config?.[AWS_SIGN_IN_METHOD_KEY] === AWS_SIGN_IN_AS_SERVER;
}

/*
 * Whether the form asks how OneUptime signs in: only where there is a choice.
 * One saved with the server's identity keeps it, so that it can be moved to an
 * access key once whoever runs the server no longer allows it.
 */
export function isAwsSignInAsked(data: {
  answer: AwsRoleSetupAnswer;
  savedConfig: JSONObject | null | undefined;
}): boolean {
  return (
    data.answer.setup?.isServerIdentityAllowed === true ||
    signsInAsTheServer(data.savedConfig)
  );
}

/*
 * What is wrong with one of an AWS connection's settings as it is typed: a
 * user's or a session's ARN is easily copied in place of the role's. The
 * server checks the same, and more, when the settings are tested and saved.
 */
export function getAwsSecurityHubFieldError(data: {
  fieldKey: string;
  // The connection's settings, as the form holds them.
  config: JSONObject;
}): string | null {
  const roleArn: string = String(data.config[AWS_ROLE_ARN_KEY] || "");

  return data.fieldKey === AWS_ROLE_ARN_KEY && roleArn && !isAwsRoleArn(roleArn)
    ? AWS_ROLE_ARN_INVALID
    : null;
}

/*
 * What a form draws under one of an AWS connection's settings: under how it
 * signs in, why the server's identity would not work; under the role's ARN,
 * what to make the role with.
 */
export function getAwsSecurityHubFieldFooter(data: {
  fieldKey: string;
  // The connection's settings, as the form holds them.
  config: JSONObject;
  answer: AwsRoleSetupAnswer;
}): ReactElement | undefined {
  const { setup, error }: AwsRoleSetupAnswer = data.answer;
  const isTheServer: boolean = signsInAsTheServer(data.config);

  if (data.fieldKey === AWS_SIGN_IN_METHOD_KEY) {
    if (!isTheServer || !setup) {
      return undefined;
    }

    if (setup.isServerIdentityAllowed && setup.trustedPrincipalArn) {
      return undefined;
    }

    return (
      <div className="mt-2" data-testid="aws-server-identity-unavailable">
        <Alert
          title={
            setup.isServerIdentityAllowed
              ? AWS_SERVER_IDENTITY_MISSING
              : AWS_SERVER_IDENTITY_NOT_ALLOWED
          }
          type={AlertType.WARNING}
        />
      </div>
    );
  }

  if (data.fieldKey !== AWS_ROLE_ARN_KEY) {
    return undefined;
  }

  if (error) {
    return (
      <div className="mt-2" data-testid="aws-security-hub-role-setup-error">
        <Alert title={error} type={AlertType.DANGER} />
      </div>
    );
  }

  // No role can trust a server that is no one in AWS, as said above it.
  if (isTheServer && setup && !setup.trustedPrincipalArn) {
    return undefined;
  }

  return (
    <AwsRoleSetupFold
      intro={
        isTheServer
          ? AWS_ROLE_SETUP_FOR_THE_SERVER
          : AWS_ROLE_SETUP_FOR_AN_ACCESS_KEY
      }
      setup={
        setup
          ? {
              externalId: setup.externalId,
              trustPolicy: getAwsSecurityHubRoleTrustPolicy({
                externalId: setup.externalId,
                trustedPrincipalArn: isTheServer
                  ? setup.trustedPrincipalArn
                  : undefined,
                region: String(data.config[AWS_REGION_KEY] || ""),
              }),
            }
          : undefined
      }
      docsPath={AWS_SECURITY_HUB_DOCS_PATH}
      dataTestIdPrefix="aws-security-hub-role"
    />
  );
}
