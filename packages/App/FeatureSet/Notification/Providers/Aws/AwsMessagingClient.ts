import AwsDefaultCredentialChain, {
  AwsChainCredentials,
} from "Common/Server/Utils/Aws/AwsDefaultCredentialChain";
import {
  AwsCredentials,
  getAwsHost,
} from "Common/Server/Utils/CloudConnection/Aws/AwsApi";
import AmazonSesProjectRole, {
  AmazonSesRoleSession,
} from "Common/Server/Utils/Mail/AmazonSesProjectRole";
import AwsSecurityHubClient, {
  AwsSigV4SignResult,
} from "Common/Server/Utils/SecurityEvent/Connectors/AwsSecurityHub/AwsSecurityHubClient";
import { isAwsRegion } from "Common/Types/Cloud/AwsRegionCode";
import { isAwsRoleArn } from "Common/Types/Cloud/AwsRoleArn";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";

const XML_MESSAGE_ID_PATTERN: RegExp = /<MessageId>([^<]+)<\/MessageId>/i;
const XML_ERROR_CODE_PATTERN: RegExp = /<Code>([^<]+)<\/Code>/i;
const XML_ERROR_MESSAGE_PATTERN: RegExp = /<Message>([^<]+)<\/Message>/i;

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export interface ResolvedAwsCallContext {
  region: string;
  credentials: AwsCredentials;
  secretsToScrub: Array<string>;
}

export async function resolveAwsMessagingCredentials(data: {
  providerLabel: string;
  config: JSONObject | undefined;
  secrets: JSONObject | undefined;
  projectId?: ObjectID | undefined;
  configId?: string | undefined;
}): Promise<ResolvedAwsCallContext> {
  const region: string = readStr(data.config, "region").toLowerCase();

  if (!region) {
    throw new BadDataException(
      `${data.providerLabel}: AWS Region is required.`,
    ).asUserError();
  }

  if (!isAwsRegion(region)) {
    throw new BadDataException(
      `${data.providerLabel}: "${region}" is not a valid AWS Region code.`,
    ).asUserError();
  }

  const authType: string =
    readStr(data.config, "authenticationType") || "Access Key";
  const isProjectScopedConfig: boolean = Boolean(
    data.projectId && data.configId,
  );

  if (authType === "Server IAM Role") {
    if (isProjectScopedConfig) {
      throw new BadDataException(
        `${data.providerLabel}: Project configs cannot use "Server IAM Role". Use "Access Key" or "IAM Role" with a Role ARN.`,
      ).asUserError();
    }

    const chainCreds: AwsChainCredentials =
      await AwsDefaultCredentialChain.getShared().getCredentials({
        regionHint: region,
      });

    return {
      region,
      credentials: {
        accessKeyId: chainCreds.accessKeyId,
        secretAccessKey: chainCreds.secretAccessKey,
        sessionToken: chainCreds.sessionToken || undefined,
      },
      secretsToScrub: [
        chainCreds.secretAccessKey,
        chainCreds.sessionToken || "",
      ].filter(Boolean),
    };
  }

  if (authType === "IAM Role") {
    const roleArn: string = readStr(data.config, "roleArn");

    if (!roleArn) {
      if (!isProjectScopedConfig) {
        // Global/server-level config selecting IAM Role without ARN uses the server's IAM credential chain.
        const chainCreds: AwsChainCredentials =
          await AwsDefaultCredentialChain.getShared().getCredentials({
            regionHint: region,
          });

        return {
          region,
          credentials: {
            accessKeyId: chainCreds.accessKeyId,
            secretAccessKey: chainCreds.secretAccessKey,
            sessionToken: chainCreds.sessionToken || undefined,
          },
          secretsToScrub: [
            chainCreds.secretAccessKey,
            chainCreds.sessionToken || "",
          ].filter(Boolean),
        };
      }

      throw new BadDataException(
        `${data.providerLabel}: IAM Role ARN is required when using IAM Role authentication.`,
      ).asUserError();
    }

    if (!isAwsRoleArn(roleArn)) {
      throw new BadDataException(
        `${data.providerLabel}: IAM Role ARN is not valid.`,
      ).asUserError();
    }

    if (!data.projectId) {
      throw new BadDataException(
        `${data.providerLabel}: Cross-account IAM Role ARN requires a project scope; use "Server IAM Role" for server-level credentials.`,
      ).asUserError();
    }

    const session: AmazonSesRoleSession = await AmazonSesProjectRole.getSession(
      {
        projectId: data.projectId.toString(),
        configId: data.configId || "default",
        roleArn,
        region,
      },
    );

    return {
      region,
      credentials: session.credentials,
      secretsToScrub: [
        session.credentials.secretAccessKey,
        session.credentials.sessionToken || "",
      ].filter(Boolean),
    };
  }

  // Default: Access Key
  const accessKeyId: string = readStr(data.config, "accessKeyId");
  const secretAccessKey: string = readStr(data.secrets, "secretAccessKey");
  const sessionToken: string = readStr(data.secrets, "sessionToken");

  if (!accessKeyId || !secretAccessKey) {
    throw new BadDataException(
      `${data.providerLabel}: AWS Access Key ID and Secret Access Key are required.`,
    ).asUserError();
  }

  return {
    region,
    credentials: {
      accessKeyId,
      secretAccessKey,
      sessionToken: sessionToken || undefined,
    },
    secretsToScrub: [secretAccessKey, sessionToken].filter(Boolean),
  };
}

export async function sendAwsJsonRpcRequest(data: {
  providerLabel: string;
  signingService: string;
  hostService: string;
  target: string;
  payload: JSONObject;
  context: ResolvedAwsCallContext;
  slotIdentifier: string;
  now?: Date | undefined;
}): Promise<JSONObject> {
  const host: string = getAwsHost(data.hostService, data.context.region);
  const url: string = `https://${host}/`;
  const body: string = JSON.stringify(data.payload);

  const signed: AwsSigV4SignResult = AwsSecurityHubClient.signRequest({
    method: "POST",
    host,
    path: "/",
    headers: {
      "Content-Type": "application/x-amz-json-1.0",
      "X-Amz-Target": data.target,
    },
    body,
    region: data.context.region,
    service: data.signingService,
    accessKeyId: data.context.credentials.accessKeyId,
    secretAccessKey: data.context.credentials.secretAccessKey,
    sessionToken: data.context.credentials.sessionToken,
    date: data.now || new Date(),
  });

  const headers: Record<string, string> = { ...signed.headers };

  const response: ProviderHttpResponse = await ProviderHttpClient.request({
    providerName: data.providerLabel,
    mode: "public",
    url,
    method: "POST",
    headers,
    body,
    slotKey: ProviderHttpClient.buildSlotKey(
      data.providerLabel,
      data.slotIdentifier,
    ),
    secretsToScrub: data.context.secretsToScrub,
  });

  if (response.status < 200 || response.status >= 300) {
    const detail: string = parseAwsJsonError(
      response.bodyText,
      data.context.secretsToScrub,
    );
    const error: BadDataException = new BadDataException(
      `${data.providerLabel} returned HTTP ${response.status}${detail ? `: ${detail}` : ""}.`,
    ).asUserError();
    (error as unknown as { statusCode?: number | undefined }).statusCode =
      response.status;
    throw error;
  }

  try {
    return (JSON.parse(response.bodyText || "{}") || {}) as JSONObject;
  } catch {
    return {};
  }
}

export async function sendAwsQueryRequest(data: {
  providerLabel: string;
  service: string;
  params: Record<string, string>;
  context: ResolvedAwsCallContext;
  slotIdentifier: string;
  now?: Date | undefined;
}): Promise<{ rawXml: string; messageId?: string | undefined }> {
  const host: string = getAwsHost(data.service, data.context.region);
  const url: string = `https://${host}/`;

  const body: string = Object.keys(data.params)
    .sort()
    .map((key: string): string => {
      return `${AwsSecurityHubClient.uriEncode(key)}=${AwsSecurityHubClient.uriEncode(data.params[key] || "")}`;
    })
    .join("&");

  const signed: AwsSigV4SignResult = AwsSecurityHubClient.signRequest({
    method: "POST",
    host,
    path: "/",
    headers: {
      "Content-Type": "application/x-www-form-urlencoded; charset=utf-8",
    },
    body,
    region: data.context.region,
    service: data.service,
    accessKeyId: data.context.credentials.accessKeyId,
    secretAccessKey: data.context.credentials.secretAccessKey,
    sessionToken: data.context.credentials.sessionToken,
    date: data.now || new Date(),
  });

  const headers: Record<string, string> = { ...signed.headers };

  const response: ProviderHttpResponse = await ProviderHttpClient.request({
    providerName: data.providerLabel,
    mode: "public",
    url,
    method: "POST",
    headers,
    body,
    slotKey: ProviderHttpClient.buildSlotKey(
      data.providerLabel,
      data.slotIdentifier,
    ),
    secretsToScrub: data.context.secretsToScrub,
  });

  if (response.status < 200 || response.status >= 300) {
    const detail: string = parseAwsXmlError(
      response.bodyText,
      data.context.secretsToScrub,
    );
    const error: BadDataException = new BadDataException(
      `${data.providerLabel} returned HTTP ${response.status}${detail ? `: ${detail}` : ""}.`,
    ).asUserError();
    (error as unknown as { statusCode?: number | undefined }).statusCode =
      response.status;
    throw error;
  }

  const msgMatch: RegExpExecArray | null = XML_MESSAGE_ID_PATTERN.exec(
    response.bodyText,
  );

  return {
    rawXml: response.bodyText,
    messageId: msgMatch ? msgMatch[1]!.trim() : undefined,
  };
}

function parseAwsJsonError(bodyText: string, secrets: Array<string>): string {
  try {
    const parsed: Record<string, unknown> = JSON.parse(bodyText) as Record<
      string,
      unknown
    >;
    const rawType: string =
      typeof parsed["__type"] === "string"
        ? parsed["__type"].split("#").pop() || parsed["__type"]
        : "";
    const message: string =
      typeof parsed["message"] === "string"
        ? parsed["message"]
        : typeof parsed["Message"] === "string"
          ? parsed["Message"]
          : "";
    const combined: string = [rawType, message].filter(Boolean).join(" - ");
    return ProviderHttpClient.scrub(combined || bodyText, secrets);
  } catch {
    return ProviderHttpClient.scrub(bodyText, secrets);
  }
}

function parseAwsXmlError(bodyText: string, secrets: Array<string>): string {
  const codeMatch: RegExpExecArray | null =
    XML_ERROR_CODE_PATTERN.exec(bodyText);
  const msgMatch: RegExpExecArray | null =
    XML_ERROR_MESSAGE_PATTERN.exec(bodyText);

  const combined: string = [
    codeMatch ? codeMatch[1]!.trim() : "",
    msgMatch ? msgMatch[1]!.trim() : "",
  ]
    .filter(Boolean)
    .join(" - ");

  return ProviderHttpClient.scrub(combined || bodyText, secrets);
}
