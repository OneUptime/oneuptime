import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import {
  AMAZON_SES_ROLE_SETUP_ROUTE,
  AmazonSesRoleSetup,
  readAmazonSesRoleSetup,
} from "Common/Types/Email/AmazonSesRoleSetup";
import { AMAZON_SES_ROLE_NOT_AVAILABLE } from "Common/Types/Email/AmazonSesRoleWords";
import { JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { NOTIFICATION_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import AwsRoleSetupFold, {
  AWS_ROLE_SETUP_UNREADABLE,
} from "../Connections/AwsRoleSetupFold";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHAT TO MAKE A PROJECT'S AMAZON SES ROLE WITH (#7378), under the Role ARN
 * of a Custom SMTP Config's Amazon SES step.
 *
 * A config that signs in with an IAM role in the project's own AWS account
 * needs the role made first: trusting OneUptime's AWS account, with this
 * project's email external id, and allowed ses:SendEmail. The server says
 * what that is (GET /smtp-config/aws-role-setup): the external id and a
 * trust policy written for it, folded under one quiet line
 * (AwsRoleSetupFold). Cloud Connect's IAM role shows its external id the same
 * way, in its setup command.
 *
 * A server with no AWS identity to sign in with says so instead, unfolded:
 * the role could not be signed in to, so an access key is the way. Nothing
 * here is a secret - the external id and OneUptime's account are what
 * every role trusting OneUptime names - and nothing here is a key.
 */

export const AMAZON_SES_ROLE_SETUP_INTRO: string = translationKey(
  "Create the role with this trust policy, then allow it ses:SendEmail on your sender's identity.",
);

// Where the docs say how to make the role, in every language the docs have.
export const AMAZON_SES_ROLE_DOCS_PATH: string = "/emails/email-providers";

// The project's role setup, as the server answers it; throws what failed.
export async function getAmazonSesRoleSetup(): Promise<AmazonSesRoleSetup> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      url: URL.fromString(NOTIFICATION_URL.toString()).addRoute(
        AMAZON_SES_ROLE_SETUP_ROUTE,
      ),
      // The project to answer for: a custom route is sent no tenant otherwise.
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  const setup: AmazonSesRoleSetup | null = readAmazonSesRoleSetup(
    response.data,
  );

  if (!setup) {
    throw new Error(AWS_ROLE_SETUP_UNREADABLE);
  }

  return setup;
}

export interface ComponentProps {
  // Asks the server; a test hands in its own.
  loadSetup?: (() => Promise<AmazonSesRoleSetup>) | undefined;
}

const AmazonSesRoleSetupPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [setup, setSetup] = useState<AmazonSesRoleSetup | null>(null);
  const [error, setError] = useState<string>("");

  useEffect(() => {
    let isCurrent: boolean = true;
    const load: () => Promise<AmazonSesRoleSetup> =
      props.loadSetup || getAmazonSesRoleSetup;

    load()
      .then((loaded: AmazonSesRoleSetup) => {
        if (isCurrent) {
          setSetup(loaded);
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  if (error) {
    return (
      <div className="mt-2" data-testid="amazon-ses-role-setup-error">
        <Alert title={error} type={AlertType.DANGER} />
      </div>
    );
  }

  if (setup && !setup.isAvailable) {
    return (
      <div className="mt-2" data-testid="amazon-ses-role-setup-unavailable">
        <Alert title={AMAZON_SES_ROLE_NOT_AVAILABLE} type={AlertType.WARNING} />
      </div>
    );
  }

  return (
    <AwsRoleSetupFold
      intro={AMAZON_SES_ROLE_SETUP_INTRO}
      setup={
        setup
          ? {
              externalId: setup.externalId,
              trustPolicy: setup.trustPolicy || "",
            }
          : undefined
      }
      docsPath={AMAZON_SES_ROLE_DOCS_PATH}
      dataTestIdPrefix="amazon-ses-role"
    />
  );
};

export default AmazonSesRoleSetupPanel;
