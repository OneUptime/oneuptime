import { describe, expect, test } from "@jest/globals";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../../../Server/Utils/DataSource/HttpFetch";
import NeuVectorConnector, {
  NEUVECTOR_CONTROLLER_CHECK_NAME,
  NEUVECTOR_WORKLOADS_CHECK_NAME,
} from "../../../../../../Server/Utils/SecurityEvent/Connectors/NeuVector/NeuVectorConnector";
import {
  ConnectorTransport,
  SecurityConnectorSettings,
} from "../../../../../../Server/Utils/SecurityEvent/Connectors/Types";
import { JSONObject } from "../../../../../../Types/JSON";
import { SecurityConnectorCheck } from "../../../../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import { PUSHED_ALERTS_NOTHING_TO_POLL } from "../../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  NEUVECTOR_API_KEY_KEY,
  NEUVECTOR_CONTROLLER_URL_KEY,
  NEUVECTOR_PASSWORD_KEY,
  NEUVECTOR_USERNAME_KEY,
} from "../../../../../../Types/SecurityEvent/NeuVector/NeuVectorConnectionSettings";

function settings(
  config: JSONObject = {},
  secrets: JSONObject = {},
): SecurityConnectorSettings {
  return {
    provider: SecurityEventConnectorProvider.NeuVector,
    config,
    secrets,
    alertingOnly: false,
  };
}

describe("NeuVectorConnector", () => {
  test("accepts an empty alerts-only connection and skips controller checks on test", async () => {
    const connector: NeuVectorConnector = new NeuVectorConnector();
    const empty: SecurityConnectorSettings = settings();

    expect(() => {
      connector.validateSettings(empty);
    }).not.toThrow();

    const checks: Array<SecurityConnectorCheck> =
      await connector.testConnection(empty, { requestTimeoutInMs: 5000 });
    expect(checks).toHaveLength(1);
    expect(checks[0]!.name).toBe(NEUVECTOR_CONTROLLER_CHECK_NAME);
    expect(checks[0]!.status).toBe("skip");
    expect(checks[0]!.message).toContain("No Controller URL is set");
  });

  test("validates controller URL, API key format, and rejects ambiguous auth combinations", () => {
    const connector: NeuVectorConnector = new NeuVectorConnector();

    expect(() => {
      connector.validateSettings(
        settings({
          [NEUVECTOR_CONTROLLER_URL_KEY]: "https://nv.example.com:10443",
        }),
      );
    }).toThrow(/API key/);

    expect(() => {
      connector.validateSettings(
        settings(
          {},
          {
            [NEUVECTOR_API_KEY_KEY]: "oneuptime:secret123",
          },
        ),
      );
    }).toThrow(/Controller URL/);

    expect(() => {
      connector.validateSettings(
        settings(
          {
            [NEUVECTOR_CONTROLLER_URL_KEY]: "https://nv.example.com:10443",
            [NEUVECTOR_USERNAME_KEY]: "oneuptime",
          },
          {
            [NEUVECTOR_API_KEY_KEY]: "oneuptime:secret123",
            [NEUVECTOR_PASSWORD_KEY]: "pw",
          },
        ),
      );
    }).toThrow(/not both/);

    expect(() => {
      connector.validateSettings(
        settings(
          {
            [NEUVECTOR_CONTROLLER_URL_KEY]: "https://nv.example.com:10443",
            [NEUVECTOR_USERNAME_KEY]: "oneuptime",
          },
          {},
        ),
      );
    }).toThrow(/Missing: Password/);
  });

  test("testConnection verifies summary and workload API access and warns on cleartext public HTTP", async () => {
    const transport: ConnectorTransport = async (
      req: DataSourceHttpRequest,
    ): Promise<DataSourceHttpResponse> => {
      if (req.url.includes("/v1/system/summary")) {
        return {
          statusCode: 200,
          bodyText: "{}",
          bodyJson: {
            summary: {
              hosts: 4,
              enforcers: 4,
              running_workloads: 50,
              running_pods: 20,
              platform: "Kubernetes",
              kube_version: "1.31.0",
            },
          },
        };
      }
      if (req.url.includes("/v1/workload")) {
        return {
          statusCode: 200,
          bodyText: "{}",
          bodyJson: {
            workloads: [
              {
                id: "a".repeat(64),
                name: "pod-1",
                display_name: "pod-1",
                pod_name: "pod-1",
                domain: "default",
                host_name: "node-1",
                state: "protect",
                cap_quarantine: true,
              },
            ],
          },
        };
      }
      return { statusCode: 404, bodyText: "Not found", bodyJson: undefined };
    };

    const connector: NeuVectorConnector = new NeuVectorConnector(transport);
    const httpsChecks: Array<SecurityConnectorCheck> =
      await connector.testConnection(
        settings(
          { [NEUVECTOR_CONTROLLER_URL_KEY]: "https://nv.example.com:10443" },
          { [NEUVECTOR_API_KEY_KEY]: "oneuptime:secret123" },
        ),
        { requestTimeoutInMs: 5000 },
      );

    expect(httpsChecks).toHaveLength(2);
    expect(httpsChecks[0]!.status).toBe("pass");
    expect(httpsChecks[0]!.message).toContain("Kubernetes 1.31.0");
    expect(httpsChecks[1]!.name).toBe(NEUVECTOR_WORKLOADS_CHECK_NAME);
    expect(httpsChecks[1]!.status).toBe("pass");

    const httpChecks: Array<SecurityConnectorCheck> =
      await connector.testConnection(
        settings(
          { [NEUVECTOR_CONTROLLER_URL_KEY]: "http://nv.example.com:10443" },
          { [NEUVECTOR_API_KEY_KEY]: "oneuptime:secret123" },
        ),
        { requestTimeoutInMs: 5000 },
      );

    expect(httpChecks[0]!.status).toBe("warn");
    expect(httpChecks[0]!.message).toContain("switch to https");
  });

  test("refuses polling via fetchEvents", async () => {
    const connector: NeuVectorConnector = new NeuVectorConnector();

    await expect(
      connector.fetchEvents(
        settings(),
        { startTime: new Date(0), endTime: new Date() },
        {
          maxRequests: 1,
          maxEvents: 10,
          requestTimeoutInMs: 5000,
          sampleLimit: 5,
        },
      ),
    ).rejects.toThrow(PUSHED_ALERTS_NOTHING_TO_POLL);
  });
});
