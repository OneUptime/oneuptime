import BadDataException from "../../../../../Types/Exception/BadDataException";
import { SecurityConnectorCheck } from "../../../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  PUSHED_ALERTS_NOTHING_TO_POLL,
  SecurityEventConnectorDefinition,
  getSecurityEventConnectorDefinition,
} from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  NEUVECTOR_API_KEY_KEY,
  NEUVECTOR_CA_CERTIFICATE_KEY,
  NEUVECTOR_CONTROLLER_URL_KEY,
  NEUVECTOR_PASSWORD_KEY,
  NEUVECTOR_USERNAME_KEY,
} from "../../../../../Types/SecurityEvent/NeuVector/NeuVectorConnectionSettings";
import {
  SecurityAddressScope,
  getSecurityAddressScope,
} from "../../../../../Utils/SecurityCase/SecurityConnectionMatch";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../DataSource/HttpFetch";
import { redactLogString } from "../../../LogRedaction";
import ConnectorErrorMessage from "../../ConnectorErrorMessage";
import NeuVectorResponseClient, {
  NeuVectorSystemSummary,
  NeuVectorWorkload,
  normalizeNeuVectorControllerUrl,
  validateNeuVectorApiKey,
  validateNeuVectorCaCertificate,
} from "../../Response/NeuVectorResponseClient";
import {
  ConnectorFetchOptions,
  ConnectorFetchResult,
  ConnectorFetchWindow,
  ConnectorTestOptions,
  ConnectorTransport,
  SecurityConnectorSettings,
  SecurityEventConnector,
  makeCheck,
  readSettingString,
} from "../Types";

/*
 * THE NEUVECTOR CONNECTION (#11811).
 *
 * NeuVector pushes its security events and CVE scan reports to OneUptime
 * through its JSON webhook (alertsArePushed), so nothing here polls:
 * fetchEvents refuses and the poller skips it. The optional controller API
 * settings (Controller URL + API key, or Username & Password, plus optional
 * CA certificate) are only used to test the controller connection and to
 * quarantine or release containers through Security Playbooks.
 */

export const NEUVECTOR_CONTROLLER_CHECK_NAME: string =
  "Reach and sign in to the NeuVector controller";
export const NEUVECTOR_WORKLOADS_CHECK_NAME: string =
  "Read running workloads for quarantine";

export interface NeuVectorControllerSettings {
  controllerUrl: string;
  apiKey: string;
  username: string;
  password: string;
  caCertificate?: string | undefined;
}

function errorText(error: unknown): string {
  return redactLogString(
    ConnectorErrorMessage.toMessage(error, { truncate: false }),
  );
}

function isControllerReachedInTheClear(controllerUrl: string): boolean {
  const url: URL = new URL(controllerUrl);

  if (url.protocol !== "http:") {
    return false;
  }

  const host: string = url.hostname.replace(/^\[|\]$/g, "").toLowerCase();

  if (host === "localhost" || host.endsWith(".localhost")) {
    return false;
  }

  const scope: SecurityAddressScope | null = getSecurityAddressScope(host);

  return (
    scope !== SecurityAddressScope.Private &&
    scope !== SecurityAddressScope.Local
  );
}

export default class NeuVectorConnector implements SecurityEventConnector {
  public provider: SecurityEventConnectorProvider =
    SecurityEventConnectorProvider.NeuVector;

  private transport: ConnectorTransport;

  public constructor(transport?: ConnectorTransport | undefined) {
    this.transport =
      transport ||
      ((request: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
        return DataSourceHttpFetch.fetch(request);
      });
  }

  private static getDefinition(): SecurityEventConnectorDefinition {
    const definition: SecurityEventConnectorDefinition | undefined =
      getSecurityEventConnectorDefinition(
        SecurityEventConnectorProvider.NeuVector,
      );

    if (!definition) {
      throw new BadDataException(
        "NeuVector is missing from the connector catalog.",
      );
    }

    return definition;
  }

  private static fieldTitle(key: string): string {
    const definition: SecurityEventConnectorDefinition = this.getDefinition();
    const field: { title: string } | undefined = [
      ...definition.configFields,
      ...definition.secretFields,
    ].find((candidate: { key: string }): boolean => {
      return candidate.key === key;
    });

    return field?.title || key;
  }

  /*
   * Parse and validate optional controller API settings. Returns null when
   * every controller field is empty (alerts-only connection).
   */
  public static readControllerSettings(
    settings: SecurityConnectorSettings,
  ): NeuVectorControllerSettings | null {
    const rawUrl: string = readSettingString(
      settings.config,
      NEUVECTOR_CONTROLLER_URL_KEY,
    );
    const rawApiKey: string = readSettingString(
      settings.secrets,
      NEUVECTOR_API_KEY_KEY,
    );
    const username: string = readSettingString(
      settings.config,
      NEUVECTOR_USERNAME_KEY,
    );
    const password: string = readSettingString(
      settings.secrets,
      NEUVECTOR_PASSWORD_KEY,
    );
    const rawCa: string = readSettingString(
      settings.secrets,
      NEUVECTOR_CA_CERTIFICATE_KEY,
    );

    if (!rawUrl && !rawApiKey && !username && !password && !rawCa) {
      return null;
    }

    if (!rawUrl) {
      throw new BadDataException(
        `NeuVector's REST API needs its ${this.fieldTitle(NEUVECTOR_CONTROLLER_URL_KEY)} beside its credentials.`,
      );
    }

    const controllerUrl: string = normalizeNeuVectorControllerUrl(rawUrl);
    const caCertificate: string | undefined = validateNeuVectorCaCertificate({
      caCertificate: rawCa,
      isHttps: controllerUrl.startsWith("https:"),
      fieldTitle: this.fieldTitle(NEUVECTOR_CA_CERTIFICATE_KEY),
    });

    const hasUserPass: boolean = Boolean(username || password);

    if (rawApiKey && hasUserPass) {
      throw new BadDataException(
        `Sign in to NeuVector with an ${this.fieldTitle(NEUVECTOR_API_KEY_KEY)} or with ${this.fieldTitle(NEUVECTOR_USERNAME_KEY)} and ${this.fieldTitle(NEUVECTOR_PASSWORD_KEY)}, not both.`,
      );
    }

    if (rawApiKey) {
      const apiKey: string = validateNeuVectorApiKey(rawApiKey);

      return {
        controllerUrl,
        apiKey,
        username: "",
        password: "",
        ...(caCertificate ? { caCertificate } : {}),
      };
    }

    if (!username && !password) {
      throw new BadDataException(
        `Provide an ${this.fieldTitle(NEUVECTOR_API_KEY_KEY)} (recommended) or a ${this.fieldTitle(NEUVECTOR_USERNAME_KEY)} and ${this.fieldTitle(NEUVECTOR_PASSWORD_KEY)} to connect to the NeuVector controller.`,
      );
    }

    if (!username || !password) {
      const missing: string = !username
        ? this.fieldTitle(NEUVECTOR_USERNAME_KEY)
        : this.fieldTitle(NEUVECTOR_PASSWORD_KEY);

      throw new BadDataException(
        `Signing in to NeuVector with a user account needs both ${this.fieldTitle(NEUVECTOR_USERNAME_KEY)} and ${this.fieldTitle(NEUVECTOR_PASSWORD_KEY)}. Missing: ${missing}.`,
      );
    }

    return {
      controllerUrl,
      apiKey: "",
      username,
      password,
      ...(caCertificate ? { caCertificate } : {}),
    };
  }

  public validateSettings(settings: SecurityConnectorSettings): void {
    if (settings.provider !== this.provider) {
      throw new BadDataException(
        `Settings are for provider "${String(settings.provider)}", not NeuVector.`,
      );
    }

    NeuVectorConnector.readControllerSettings(settings);
  }

  public static buildClientFor(
    controller: NeuVectorControllerSettings,
    transport: ConnectorTransport,
  ): NeuVectorResponseClient {
    return new NeuVectorResponseClient({
      controllerUrl: controller.controllerUrl,
      apiKey: controller.apiKey || undefined,
      username: controller.username || undefined,
      password: controller.password || undefined,
      caCertificate: controller.caCertificate,
      transport,
    });
  }

  public async testConnection(
    settings: SecurityConnectorSettings,
    _options: ConnectorTestOptions,
  ): Promise<Array<SecurityConnectorCheck>> {
    let controller: NeuVectorControllerSettings | null = null;
    const startedAtMs: number = Date.now();

    try {
      controller = NeuVectorConnector.readControllerSettings(settings);
    } catch (error) {
      return [
        makeCheck({
          key: "reachability",
          name: NEUVECTOR_CONTROLLER_CHECK_NAME,
          status: "fail",
          startedAtMs,
          message: errorText(error),
        }),
      ];
    }

    if (!controller) {
      return [
        makeCheck({
          key: "reachability",
          name: NEUVECTOR_CONTROLLER_CHECK_NAME,
          status: "skip",
          startedAtMs,
          message:
            "No Controller URL is set, so this connection only receives NeuVector alerts and CVE reports. Add the Controller URL and an API key to quarantine containers.",
        }),
      ];
    }

    const client: NeuVectorResponseClient = NeuVectorConnector.buildClientFor(
      controller,
      this.transport,
    );
    const checks: Array<SecurityConnectorCheck> = [];

    try {
      const summaryStart: number = Date.now();
      let summary: NeuVectorSystemSummary;

      try {
        summary = await client.readSystemSummary();
      } catch (error) {
        checks.push(
          makeCheck({
            key: "reachability",
            name: NEUVECTOR_CONTROLLER_CHECK_NAME,
            status: "fail",
            startedAtMs: summaryStart,
            message: errorText(error),
          }),
        );
        checks.push(
          makeCheck({
            key: "workloads",
            name: NEUVECTOR_WORKLOADS_CHECK_NAME,
            status: "skip",
            startedAtMs: Date.now(),
            message:
              "Skipped until OneUptime can reach and sign in to the NeuVector controller.",
          }),
        );
        return checks;
      }

      const details: Array<string> = [];

      if (summary.platform) {
        details.push(
          summary.kubeVersion
            ? `${summary.platform} ${summary.kubeVersion}`
            : summary.platform,
        );
      }
      details.push(`${summary.hosts} hosts`);
      details.push(`${summary.enforcers} enforcers`);
      details.push(`${summary.runningPods} running pods`);

      const clearTextWarning: string = isControllerReachedInTheClear(
        controller.controllerUrl,
      )
        ? " Reached over http across a network — switch to https so credentials stay encrypted."
        : "";

      checks.push(
        makeCheck({
          key: "reachability",
          name: NEUVECTOR_CONTROLLER_CHECK_NAME,
          status: clearTextWarning ? "warn" : "pass",
          startedAtMs: summaryStart,
          message: `Connected to NeuVector (${details.join(", ")}).${clearTextWarning}`,
        }),
      );

      const workloadsStart: number = Date.now();

      try {
        const sample: Array<NeuVectorWorkload> =
          await client.listWorkloadsBrief({ limit: 1 });
        checks.push(
          makeCheck({
            key: "workloads",
            name: NEUVECTOR_WORKLOADS_CHECK_NAME,
            status: "pass",
            startedAtMs: workloadsStart,
            message:
              sample.length > 0
                ? "Workload API is readable; container quarantine playbooks can look up and isolate running pods."
                : "Workload API is readable (no running pods returned yet).",
          }),
        );
      } catch (error) {
        checks.push(
          makeCheck({
            key: "workloads",
            name: NEUVECTOR_WORKLOADS_CHECK_NAME,
            status: "fail",
            startedAtMs: workloadsStart,
            message: errorText(error),
          }),
        );
      }

      return checks;
    } finally {
      await client.close();
    }
  }

  public async fetchEvents(
    _settings: SecurityConnectorSettings,
    _window: ConnectorFetchWindow,
    _options: ConnectorFetchOptions,
  ): Promise<ConnectorFetchResult> {
    throw new BadDataException(PUSHED_ALERTS_NOTHING_TO_POLL);
  }
}
