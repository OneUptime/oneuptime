import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import Phone from "Common/Types/Phone";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";
import {
  buildHttpTemplateRequest,
  BuiltHttpTemplateRequest,
  HttpTemplateChannel,
} from "./HttpTemplatePreset";
import {
  extractJsonPath,
  HttpTemplateVariables,
  matchesSuccessBodyPattern,
} from "./HttpTemplateRenderer";

export interface HttpTemplateExecutionResult {
  providerMessageId: string;
  statusMessage: string;
  fromNumber?: Phone | undefined;
}

export default class HttpTemplateExecutor {
  public static async execute(data: {
    channel: HttpTemplateChannel;
    config: ResolvedCallAndSmsProviderConfig;
    vars: HttpTemplateVariables;
    fallbackId: string;
  }): Promise<HttpTemplateExecutionResult> {
    const built: BuiltHttpTemplateRequest = buildHttpTemplateRequest({
      channel: data.channel,
      config: data.config.providerConfig,
      secrets: data.config.providerSecrets,
      vars: data.vars,
    });

    const extraSecrets: Array<string> = ProviderHttpClient.collectSecrets(
      data.config.providerSecrets,
    );
    const secretsToScrub: Array<string> = Array.from(
      new Set([...built.secretsToScrub, ...extraSecrets]),
    );

    const slotIdentifier: string =
      data.config.configId || `${built.preset}:${built.url.split("?")[0]}`;

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: built.providerLabel,
      mode: "private",
      url: built.url,
      method: built.method,
      headers: built.headers,
      body: built.body,
      timeoutMs: built.timeoutMs,
      slotKey: ProviderHttpClient.buildSlotKey(
        built.providerLabel,
        slotIdentifier,
      ),
      secretsToScrub,
      tls: built.tls,
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbedBody: string = ProviderHttpClient.scrub(
        response.bodyText,
        secretsToScrub,
      );
      const detail: string = scrubbedBody ? ` (${scrubbedBody})` : "";
      const error: BadDataException = new BadDataException(
        `${built.providerLabel} returned HTTP ${response.status}${detail}.`,
      ).asUserError();
      (error as unknown as { statusCode?: number | undefined }).statusCode =
        response.status;
      throw error;
    }

    if (
      built.successBodyPattern &&
      !matchesSuccessBodyPattern(response.bodyText, built.successBodyPattern)
    ) {
      const scrubbedBody: string = ProviderHttpClient.scrub(
        response.bodyText,
        secretsToScrub,
      );
      const detail: string = scrubbedBody ? ` (${scrubbedBody})` : "";
      throw new BadDataException(
        `${built.providerLabel} response did not match expected success pattern${detail}.`,
      ).asUserError();
    }

    const extractedId: string | undefined =
      extractJsonPath(response.bodyText, built.responseIdJsonPath) ||
      (built.responseIdJsonPath
        ? extractJsonPath(response.bodyText)
        : undefined);
    const providerMessageId: string = extractedId || data.fallbackId;

    return {
      providerMessageId,
      statusMessage: `Accepted by ${built.providerLabel} (HTTP ${response.status}). Message ID: ${providerMessageId}`,
      fromNumber: built.fromNumber,
    };
  }
}
