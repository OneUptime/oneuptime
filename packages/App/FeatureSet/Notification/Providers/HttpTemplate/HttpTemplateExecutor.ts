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
import HttpTemplateTokenManager, {
  AcquiredHttpTemplateToken,
  extractTokenExchangeConfig,
  formatTokenHeaderValue,
  HttpTemplateTokenExchangeConfig,
} from "./HttpTemplateTokenManager";

export interface HttpTemplateExecutionResult {
  providerMessageId: string;
  statusMessage: string;
  fromNumber?: Phone | undefined;
}

function withInjectedTokenHeader(
  baseHeaders: Record<string, string>,
  headerName: string,
  headerValue: string,
): Record<string, string> {
  const result: Record<string, string> = {};
  const lowerTarget: string = headerName.toLowerCase();

  for (const [k, v] of Object.entries(baseHeaders)) {
    if (k.toLowerCase() !== lowerTarget) {
      result[k] = v;
    }
  }

  result[headerName] = headerValue;
  return result;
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

    const tokenConfig: HttpTemplateTokenExchangeConfig | null =
      extractTokenExchangeConfig({
        config: data.config.providerConfig,
        secrets: data.config.providerSecrets,
        providerLabel: built.providerLabel,
        timeoutMs: built.timeoutMs,
        tls: built.tls,
      });

    let headers: Record<string, string> = { ...built.headers };
    let acquiredToken: AcquiredHttpTemplateToken | null = null;

    if (tokenConfig) {
      acquiredToken = await HttpTemplateTokenManager.getToken({
        slotIdentifier,
        tokenConfig,
        extraSecretsToScrub: secretsToScrub,
      });
      if (!secretsToScrub.includes(acquiredToken.token)) {
        secretsToScrub.push(acquiredToken.token);
      }
      headers = withInjectedTokenHeader(
        headers,
        acquiredToken.headerName,
        formatTokenHeaderValue(acquiredToken.headerPrefix, acquiredToken.token),
      );
    }

    const sendOnce: (
      requestHeaders: Record<string, string>,
    ) => Promise<ProviderHttpResponse> = async (
      requestHeaders: Record<string, string>,
    ): Promise<ProviderHttpResponse> => {
      return await ProviderHttpClient.request({
        providerName: built.providerLabel,
        mode: "private",
        url: built.url,
        method: built.method,
        headers: requestHeaders,
        body: built.body,
        timeoutMs: built.timeoutMs,
        slotKey: ProviderHttpClient.buildSlotKey(
          built.providerLabel,
          slotIdentifier,
        ),
        secretsToScrub,
        tls: built.tls,
      });
    };

    let response: ProviderHttpResponse = await sendOnce(headers);

    /*
     * On HTTP 401 with token exchange enabled, invalidate the cached token and
     * perform exactly one clean re-authentication + retry so a revoked or
     * clock-skewed token never drops an on-call page.
     */
    if (response.status === 401 && tokenConfig && acquiredToken) {
      HttpTemplateTokenManager.invalidate(acquiredToken.cacheKey);
      const refreshedToken: AcquiredHttpTemplateToken =
        await HttpTemplateTokenManager.getToken({
          slotIdentifier,
          tokenConfig,
          extraSecretsToScrub: secretsToScrub,
          forceRefresh: true,
        });
      if (!secretsToScrub.includes(refreshedToken.token)) {
        secretsToScrub.push(refreshedToken.token);
      }
      const retryHeaders: Record<string, string> = withInjectedTokenHeader(
        built.headers,
        refreshedToken.headerName,
        formatTokenHeaderValue(
          refreshedToken.headerPrefix,
          refreshedToken.token,
        ),
      );
      response = await sendOnce(retryHeaders);
    }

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
