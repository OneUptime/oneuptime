import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { getCloudResourceTypeLabel } from "../../../Types/Cloud/CloudResourceCatalog";
import {
  CLOUD_CONNECTION_DATA_SECURITY_LEVELS,
  CLOUD_CONNECTION_DATA_SECURITY_RESPONSES,
  CloudConnectionAuthMethod,
  CloudConnectionAuthMethodDefinition,
  CloudConnectionCatalog,
  CloudConnectionDataSecurityLevel,
  CloudConnectionDataSecurityResponse,
  CloudConnectionDefinition,
  getCloudConnectionDefinition,
} from "../../../Types/CloudConnection/CloudConnectionCatalog";
import {
  CloudConnectionAccessExtra,
  CloudConnectionSetupScope,
  canSetUpOrganization,
  getAwsExternalIdForProject,
  getCloudConnectionAccessExtras,
  getCloudConnectionSetupCommand,
} from "../../../Types/CloudConnection/CloudConnectionSetupCommands";
import {
  CloudConnectionFailureKind,
  CloudConnectionRegionCount,
  CloudConnectionTestResult,
  CloudConnectionTypeCount,
} from "../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import CloudConnectCallout, {
  CLOUD_CONNECT_CALLOUT_DESCRIPTION,
  CLOUD_CONNECT_CALLOUT_SPEND_DESCRIPTION,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectCallout";
import CloudConnectionTestDialog from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionTestDialog";
import CloudConnectionTestPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionTestPanel";
import CloudConnectionTiles from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionTiles";
import CloudResourceGroups from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudResourceGroups";
import CloudSetupCommand, {
  ACCESS_EXTRA_LINES,
  ACCESS_READS_LINE,
  ORGANIZATION_SETUP_HINTS,
  ORGANIZATION_SETUP_HINTS_FOR_ACCESS_BELOW,
  SETUP_HINTS_FOR_ACCESS_BELOW,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudSetupCommand";

/*
 * The pieces of Cloud > Connect, drawn:
 *
 *   - a tile per cloud, saying what connecting it brings and whether it is
 *     connected - or greyed, with why, without the right to connect;
 *   - the setup step: what the command does, the command itself (an AWS
 *     role's written for this project's external id), the cloud's own
 *     terminal one click away, and what OneUptime may do with the access;
 *   - the test: it waits for the settings, signs in once, and shows what
 *     it found by service and region, the accounts it read in the cloud's
 *     own word, and what reading costs - or what to fix, with the cloud's
 *     own answer kept apart;
 *   - a saved connection's test, from the list: a dialog that runs as it
 *     opens, says so while it runs, and keeps Test again beside Close;
 *   - the empty All Resources page's way in, one click to a cloud's form.
 */

const AWS: CloudConnectionDefinition = getCloudConnectionDefinition(
  CloudProvider.AWS,
)!;
const AZURE: CloudConnectionDefinition = getCloudConnectionDefinition(
  CloudProvider.Azure,
)!;
const GCP: CloudConnectionDefinition = getCloudConnectionDefinition(
  CloudProvider.GCP,
)!;

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/cloud/connect`);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the tiles", () => {
  test("one per cloud: its name, what it brings, and Connect", () => {
    render(
      <CloudConnectionTiles
        connectionCounts={{}}
        canConnect={true}
        onConnect={getJestMockFunction()}
      />,
    );

    for (const definition of CloudConnectionCatalog) {
      const tile: HTMLElement = screen.getByTestId(
        `cloud-connection-tile-${definition.provider}`,
      );

      expect(tile).toHaveTextContent(definition.title);
      expect(tile).toHaveTextContent(definition.description);
      expect(tile).toHaveTextContent("Connect");
      expect(tile).toBeEnabled();
    }
  });

  test("a connected cloud says so, how many times, and offers another", () => {
    render(
      <CloudConnectionTiles
        connectionCounts={{ aws: 1, azure: 2 }}
        canConnect={true}
        onConnect={getJestMockFunction()}
      />,
    );

    expect(
      screen.getByTestId("cloud-connection-tile-connected-aws"),
    ).toHaveTextContent(/^Connected$/);
    expect(
      screen.getByTestId("cloud-connection-tile-connected-azure"),
    ).toHaveTextContent("Connected (2)");
    expect(
      screen.queryByTestId("cloud-connection-tile-connected-gcp"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("cloud-connection-tile-aws")).toHaveTextContent(
      "Connect another",
    );
  });

  test("side by side only where the card is wide enough: stacked beside the side menu below xl", () => {
    render(
      <CloudConnectionTiles
        connectionCounts={{}}
        canConnect={true}
        onConnect={getJestMockFunction()}
      />,
    );

    const classes: Array<string> = screen
      .getByTestId("cloud-connection-tiles")
      .className.split(" ");

    expect(classes).toContain("grid-cols-1");
    expect(classes).toContain("xl:grid-cols-3");
    // At 768px beside the side menu, three columns left one word a line.
    expect(
      classes.filter((name: string): boolean => {
        return name.endsWith(":grid-cols-3") && name !== "xl:grid-cols-3";
      }),
    ).toEqual([]);
  });

  test("a click hands the cloud on", () => {
    const onConnect: MockFunction = getJestMockFunction();

    render(
      <CloudConnectionTiles
        connectionCounts={{}}
        canConnect={true}
        onConnect={onConnect}
      />,
    );

    fireEvent.click(screen.getByTestId("cloud-connection-tile-gcp"));

    expect(onConnect).toHaveBeenCalledWith(CloudProvider.GCP);
  });

  test("without the right to connect, every tile is disabled and says why", () => {
    render(
      <CloudConnectionTiles
        connectionCounts={{}}
        canConnect={false}
        connectDisabledReason="Ask a Project Admin to connect a cloud account."
        onConnect={getJestMockFunction()}
      />,
    );

    for (const definition of CloudConnectionCatalog) {
      expect(
        screen.getByTestId(`cloud-connection-tile-${definition.provider}`),
      ).toBeDisabled();
    }
  });
});

describe("the setup step", () => {
  test("Azure: what the command does, the command, its shell and its guide", () => {
    render(
      <CloudSetupCommand
        definition={AZURE}
        method={CloudConnectionAuthMethod.AzureClientSecret}
      />,
    );

    const step: HTMLElement = screen.getByTestId("cloud-setup-command");

    expect(step).toHaveTextContent(AZURE.authMethods[0]!.hint);
    expect(screen.getByTestId("cloud-setup-command-code")).toHaveTextContent(
      "az ad sp create-for-rbac",
    );
    expect(screen.getByTestId("cloud-setup-open-shell")).toHaveAttribute(
      "href",
      AZURE.shellUrl,
    );
    expect(screen.getByTestId("cloud-setup-open-shell")).toHaveTextContent(
      "Open Azure Cloud Shell",
    );
    expect(screen.getByTestId("cloud-setup-open-shell")).toHaveAttribute(
      "rel",
      "noopener noreferrer",
    );
    // The shell's name stays on one line (it wrapped beside the guide).
    expect(screen.getByTestId("cloud-setup-open-shell")).toHaveClass(
      "whitespace-nowrap",
    );
    expect(
      screen.getByTestId("cloud-setup-guide-link").getAttribute("href"),
    ).toMatch(/\/telemetry\/cloud-accounts#microsoft-azure$/);
    // What OneUptime may do with the access, in the catalog's words.
    expect(screen.getByTestId("cloud-setup-read-only")).toHaveTextContent(
      AZURE.explanation,
    );
    expect(screen.getByTestId("cloud-setup-read-only")).toHaveTextContent(
      "Never data or secrets.",
    );
  });

  test("Azure for every subscription of the tenant: the role on the tenant's root management group", () => {
    render(
      <CloudSetupCommand
        definition={AZURE}
        method={CloudConnectionAuthMethod.AzureClientSecret}
        scope={CloudConnectionSetupScope.Organization}
      />,
    );

    expect(screen.getByTestId("cloud-setup-command-code")).toHaveTextContent(
      "Microsoft.Management/managementGroups",
    );
    // Said above it: who may run it, since it assigns a role on the tenant.
    expect(screen.getByTestId("cloud-setup-hint")).toHaveTextContent(
      ORGANIZATION_SETUP_HINTS[CloudProvider.Azure],
    );
  });

  test("Google Cloud for every project of the organization: the roles on the organization", () => {
    render(
      <CloudSetupCommand
        definition={getCloudConnectionDefinition(CloudProvider.GCP)!}
        method={CloudConnectionAuthMethod.GcpServiceAccountKey}
        scope={CloudConnectionSetupScope.Organization}
      />,
    );

    expect(screen.getByTestId("cloud-setup-command-code")).toHaveTextContent(
      "gcloud organizations add-iam-policy-binding",
    );
    expect(screen.getByTestId("cloud-setup-hint")).toHaveTextContent(
      "as someone who may grant roles on it",
    );
  });

  test("each cloud's organization command says where it is run; one account's says what the method's does", () => {
    for (const definition of CloudConnectionCatalog) {
      const hint: string = ORGANIZATION_SETUP_HINTS[definition.provider];

      // Run anywhere else it fails part way: each names where it may run.
      expect(hint).toMatch(/^Run this in /);
      expect(hint).toContain("can only read");
      expect(hint).not.toBe(definition.authMethods[0]!.hint);
    }

    expect(ORGANIZATION_SETUP_HINTS[CloudProvider.AWS]).toContain(
      "management account",
    );

    render(
      <CloudSetupCommand
        definition={AZURE}
        method={CloudConnectionAuthMethod.AzureClientSecret}
        scope={CloudConnectionSetupScope.Account}
      />,
    );

    expect(screen.getByTestId("cloud-setup-hint")).toHaveTextContent(
      AZURE.authMethods[0]!.hint,
    );
  });

  test("an AWS role's command trusts this OneUptime, with this project's external id", () => {
    const externalId: string = getAwsExternalIdForProject(PROJECT_ID);

    render(
      <CloudSetupCommand
        definition={AWS}
        method={CloudConnectionAuthMethod.AwsRole}
        roleSetup={{
          isAvailable: true,
          trustedPrincipalArn: "arn:aws:iam::999988887777:root",
          externalId,
        }}
      />,
    );

    const code: HTMLElement = screen.getByTestId("cloud-setup-command-code");

    expect(code).toHaveTextContent("arn:aws:iam::999988887777:root");
    expect(code).toHaveTextContent(externalId);
    expect(code).toHaveTextContent("aws iam create-role");
    expect(code).not.toHaveTextContent("create-stack-set");
    expect(screen.getByTestId("cloud-setup-read-only")).toHaveTextContent(
      AWS.explanation,
    );
  });

  test("an AWS role for every account of the organization: a StackSet, then the management account's role", () => {
    const externalId: string = getAwsExternalIdForProject(PROJECT_ID);

    render(
      <CloudSetupCommand
        definition={AWS}
        method={CloudConnectionAuthMethod.AwsRole}
        scope={CloudConnectionSetupScope.Organization}
        roleSetup={{
          isAvailable: true,
          trustedPrincipalArn: "arn:aws:iam::999988887777:root",
          externalId,
        }}
      />,
    );

    const code: HTMLElement = screen.getByTestId("cloud-setup-command-code");

    expect(code).toHaveTextContent("aws cloudformation create-stack-set");
    expect(code).toHaveTextContent("aws iam create-role");
    expect(code).toHaveTextContent(externalId);
  });

  test("an AWS role's command waits until what it trusts is known", () => {
    render(
      <CloudSetupCommand
        definition={AWS}
        method={CloudConnectionAuthMethod.AwsRole}
      />,
    );

    expect(screen.getByTestId("cloud-setup-command-loading")).toHaveTextContent(
      "Getting the command ready…",
    );
    expect(
      screen.queryByTestId("cloud-setup-command-code"),
    ).not.toBeInTheDocument();
  });

  test("Google Cloud: a service account with the Monitoring Viewer role, its key printed", () => {
    render(
      <CloudSetupCommand
        definition={GCP}
        method={CloudConnectionAuthMethod.GcpServiceAccountKey}
      />,
    );

    const code: HTMLElement = screen.getByTestId("cloud-setup-command-code");

    expect(code).toHaveTextContent("roles/monitoring.viewer");
    expect(code).toHaveTextContent("gcloud iam service-accounts keys create");
    expect(screen.getByTestId("cloud-setup-open-shell")).toHaveAttribute(
      "href",
      GCP.shellUrl,
    );
  });
});

/*
 * Data Security's two settings, handed to the setup step (#10336): the
 * command shown is the one they write, on every cloud and every way in,
 * and the words around it say what it grants - "can only read" and "Never
 * data or secrets" only while that holds.
 */
describe("the setup step, with Data Security's settings", () => {
  const ROLE_SETUP: {
    isAvailable: boolean;
    trustedPrincipalArn: string;
    externalId: string;
  } = {
    isAvailable: true,
    trustedPrincipalArn: "arn:aws:iam::999988887777:root",
    externalId: getAwsExternalIdForProject(PROJECT_ID),
  };

  interface StepWay {
    definition: CloudConnectionDefinition;
    method: CloudConnectionAuthMethod;
    scope: CloudConnectionSetupScope;
  }

  const WAYS: Array<StepWay> = CloudConnectionCatalog.flatMap(
    (definition: CloudConnectionDefinition): Array<StepWay> => {
      return definition.authMethods.flatMap(
        (method: CloudConnectionAuthMethodDefinition): Array<StepWay> => {
          return [
            CloudConnectionSetupScope.Account,
            ...(canSetUpOrganization(definition.provider, method.method)
              ? [CloudConnectionSetupScope.Organization]
              : []),
          ].map((scope: CloudConnectionSetupScope): StepWay => {
            return { definition, method: method.method, scope };
          });
        },
      );
    },
  );

  interface StepChoice {
    dataSecurity: CloudConnectionDataSecurityLevel;
    dataSecurityResponse: CloudConnectionDataSecurityResponse;
  }

  const CHOICES: Array<StepChoice> =
    CLOUD_CONNECTION_DATA_SECURITY_LEVELS.flatMap(
      (dataSecurity: CloudConnectionDataSecurityLevel): Array<StepChoice> => {
        return CLOUD_CONNECTION_DATA_SECURITY_RESPONSES.map(
          (
            dataSecurityResponse: CloudConnectionDataSecurityResponse,
          ): StepChoice => {
            return { dataSecurity, dataSecurityResponse };
          },
        );
      },
    );

  function drawStep(way: StepWay, choice: StepChoice): void {
    render(
      <CloudSetupCommand
        definition={way.definition}
        method={way.method}
        scope={way.scope}
        dataSecurity={choice.dataSecurity}
        dataSecurityResponse={choice.dataSecurityResponse}
        roleSetup={ROLE_SETUP}
      />,
    );
  }

  // The command as drawn, whole: what a person copies and runs.
  function shownCommand(): string {
    return (
      screen.getByTestId("cloud-setup-command-code").querySelector("code")
        ?.textContent || ""
    );
  }

  function describeWay(way: StepWay, choice: StepChoice): string {
    return [
      way.definition.provider,
      way.method,
      way.scope,
      choice.dataSecurity,
      choice.dataSecurityResponse,
    ].join(" / ");
  }

  test("shows the command each choice writes, character for character, on every cloud and every way in", () => {
    let drawn: number = 0;

    for (const way of WAYS) {
      for (const choice of CHOICES) {
        drawStep(way, choice);

        expect({
          way: describeWay(way, choice),
          command: shownCommand(),
        }).toEqual({
          way: describeWay(way, choice),
          command: getCloudConnectionSetupCommand(
            way.definition.provider,
            way.method,
            { ...ROLE_SETUP, scope: way.scope, ...choice },
          ),
        });

        cleanup();
        drawn++;
      }
    }

    expect(drawn).toBe(42);
  });

  test("left out, both settings are off: the command each way in has always shown", () => {
    for (const way of WAYS) {
      render(
        <CloudSetupCommand
          definition={way.definition}
          method={way.method}
          scope={way.scope}
          roleSetup={ROLE_SETUP}
        />,
      );

      expect(shownCommand()).toBe(
        getCloudConnectionSetupCommand(way.definition.provider, way.method, {
          ...ROLE_SETUP,
          scope: way.scope,
        }),
      );
      expect(screen.getByTestId("cloud-setup-read-only")).toHaveTextContent(
        way.definition.explanation,
      );
      cleanup();
    }
  });

  test("a command that only reads keeps its words: the method's hint above it, the cloud's explanation under it", () => {
    for (const way of WAYS) {
      for (const choice of CHOICES.filter((candidate: StepChoice): boolean => {
        return getCloudConnectionAccessExtras(candidate).length === 0;
      })) {
        drawStep(way, choice);

        const hint: string =
          way.scope === CloudConnectionSetupScope.Organization
            ? ORGANIZATION_SETUP_HINTS[way.definition.provider]
            : way.definition.authMethods.find(
                (method: CloudConnectionAuthMethodDefinition): boolean => {
                  return method.method === way.method;
                },
              )!.hint;

        expect(screen.getByTestId("cloud-setup-hint")).toHaveTextContent(hint);
        expect(screen.getByTestId("cloud-setup-read-only")).toHaveTextContent(
          way.definition.explanation,
        );
        expect(
          screen.queryByTestId("cloud-setup-access"),
        ).not.toBeInTheDocument();
        cleanup();
      }
    }

    // Configuration only is one of them: it reads settings, never data.
    expect(
      getCloudConnectionAccessExtras({
        dataSecurity: "configuration",
        dataSecurityResponse: "off",
      }),
    ).toEqual([]);
  });

  test("one that reads content samples or may close an exposure: the hint names the access below, and a line under the command says each thing it grants", () => {
    for (const way of WAYS) {
      for (const choice of CHOICES) {
        const extras: Array<CloudConnectionAccessExtra> =
          getCloudConnectionAccessExtras(choice);

        if (extras.length === 0) {
          continue;
        }

        drawStep(way, choice);

        expect(screen.getByTestId("cloud-setup-hint")).toHaveTextContent(
          way.scope === CloudConnectionSetupScope.Organization
            ? ORGANIZATION_SETUP_HINTS_FOR_ACCESS_BELOW[way.definition.provider]
            : SETUP_HINTS_FOR_ACCESS_BELOW[way.method],
        );
        expect(
          screen.queryByTestId("cloud-setup-read-only"),
        ).not.toBeInTheDocument();
        expect(
          within(screen.getByTestId("cloud-setup-access"))
            .getAllByRole("listitem")
            .map((item: HTMLElement): string => {
              return item.textContent || "";
            }),
        ).toEqual([
          ACCESS_READS_LINE,
          ...extras.map((extra: CloudConnectionAccessExtra): string => {
            return ACCESS_EXTRA_LINES[extra];
          }),
        ]);

        /*
         * Nothing on the step - the command's own template included - says
         * it grants less than it does: no "can only read" beside writes,
         * no "Never data" beside content samples.
         */
        const step: string =
          screen.getByTestId("cloud-setup-command").textContent || "";
        const writes: boolean = extras.includes(
          CloudConnectionAccessExtra.DataSecurityResponse,
        );
        const readsData: boolean = extras.includes(
          CloudConnectionAccessExtra.ContentSamples,
        );

        expect({
          way: describeWay(way, choice),
          saysOnlyReadsBesideWrites: writes && step.includes("can only read"),
          saysNeverDataBesideSamples: readsData && step.includes("Never data"),
        }).toEqual({
          way: describeWay(way, choice),
          saysOnlyReadsBesideWrites: false,
          saysNeverDataBesideSamples: false,
        });
        cleanup();
      }
    }
  });

  test("each line is the one its choice adds: content samples, Close exposures and fix settings, or both, in that order", () => {
    drawStep(WAYS[0]!, {
      dataSecurity: "content",
      dataSecurityResponse: "off",
    });
    expect(
      screen.getByTestId("cloud-setup-access-content-samples"),
    ).toHaveTextContent(
      "Data Security also reads samples of what your data stores hold",
    );
    expect(
      screen.queryByTestId("cloud-setup-access-data-security-response"),
    ).not.toBeInTheDocument();
    cleanup();

    drawStep(WAYS[0]!, { dataSecurity: "off", dataSecurityResponse: "block" });
    expect(
      screen.getByTestId("cloud-setup-access-data-security-response"),
    ).toHaveTextContent(
      "Data Security may also close a data store's exposures and fix its settings.",
    );
    expect(
      screen.queryByTestId("cloud-setup-access-content-samples"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("cloud-setup-access-reads")).toHaveTextContent(
      "OneUptime reads metrics, resources and how they are set up, changes and health events.",
    );
    cleanup();

    drawStep(WAYS[0]!, {
      dataSecurity: "content",
      dataSecurityResponse: "block",
    });
    expect(
      within(screen.getByTestId("cloud-setup-access"))
        .getAllByRole("listitem")
        .map((item: HTMLElement): string | null => {
          return item.getAttribute("data-testid");
        }),
    ).toEqual([
      "cloud-setup-access-reads",
      "cloud-setup-access-content-samples",
      "cloud-setup-access-data-security-response",
    ]);
  });

  test("a hint for every way in that can grant more, and an organization's for every cloud, each saying where it is run and what it prints", () => {
    for (const definition of CloudConnectionCatalog) {
      const organization: string =
        ORGANIZATION_SETUP_HINTS_FOR_ACCESS_BELOW[definition.provider];

      expect(organization).toContain("with the access below");
      expect(organization).not.toContain("can only read");
      // Where it is run, as the read-only hint says it.
      expect(organization.split(". ")[0]).toBe(
        ORGANIZATION_SETUP_HINTS[definition.provider].split(". ")[0],
      );

      for (const method of definition.authMethods) {
        const hint: string = SETUP_HINTS_FOR_ACCESS_BELOW[method.method];

        expect(hint).toContain("with the access below");
        expect(hint).not.toContain("can only read");
        expect(hint.split(". ")[0]).toBe(method.hint.split(". ")[0]);
        // And what it prints, as the read-only hint says it.
        expect(hint.split(", and prints ")[1]).toBe(
          method.hint.split(", and prints ")[1],
        );
      }
    }
  });

  test("its words read in every language the Dashboard ships, the shells' and products' names kept as written", () => {
    const words: Array<string> = [
      ...Object.values(SETUP_HINTS_FOR_ACCESS_BELOW),
      ...Object.values(ORGANIZATION_SETUP_HINTS_FOR_ACCESS_BELOW),
      ACCESS_READS_LINE,
      ...Object.values(ACCESS_EXTRA_LINES),
    ];
    const NAMES: Array<string> = [
      "AWS CloudShell",
      "Azure Cloud Shell",
      "Google Cloud Shell",
      "Cloud Shell",
      "ARN",
      "OneUptime",
    ];

    /*
     * Four ways in, three organizations, the read-only line, and seven more a
     * command may grant: Savings actions' two among them (#11010).
     */
    expect(words).toHaveLength(15);

    for (const language of DASHBOARD_LANGUAGES) {
      const locale: Record<string, string> = readDashboardLocale(language);

      for (const english of words) {
        expect({
          language,
          english,
          worded: isWordedInDashboardLocale(english, language),
        }).toEqual({ language, english, worded: true });

        for (const name of NAMES.filter((candidate: string): boolean => {
          return english.includes(candidate);
        })) {
          expect({
            language,
            english,
            name,
            kept: locale[english]!.includes(name),
          }).toEqual({
            language,
            english,
            name,
            kept: true,
          });
        }
      }
    }
  });
});

const PASS: CloudConnectionTestResult = {
  provider: CloudProvider.AWS,
  status: "pass",
  message: "Signed in to AWS account 123456789012.",
  accounts: ["123456789012"],
  resourceCount: 7,
  resourceTypes: [
    { type: "AWS::EC2::Instance", count: 5 },
    { type: "AWS::RDS::DBInstance", count: 2 },
  ],
  regions: [
    { region: "us-east-1", count: 6 },
    { region: "eu-west-1", count: 1 },
  ],
  isSample: true,
  durationMs: 300,
};

// The API's answer to a test: its result, in the JSON the server sends.
function testAnswer(
  result: CloudConnectionTestResult,
): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(
    200,
    {
      ...result,
      resourceTypes: result.resourceTypes?.map(
        (entry: CloudConnectionTypeCount): JSONObject => {
          return { ...entry };
        },
      ),
      regions: result.regions?.map(
        (entry: CloudConnectionRegionCount): JSONObject => {
          return { ...entry };
        },
      ),
    },
    {},
  );
}

async function clickTest(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId("cloud-connection-test-button"));
  });
}

describe("the test", () => {
  test("waits for the settings it needs, and says which", () => {
    render(
      <CloudConnectionTestPanel
        definition={AWS}
        readIntervalInMinutes={10}
        disabledReason="Fill in Role ARN to test."
        runTest={getJestMockFunction()}
      />,
    );

    expect(screen.getByTestId("cloud-connection-test-panel")).toHaveTextContent(
      "Signs in and counts what there is to monitor. Nothing is kept until you connect.",
    );
    expect(screen.getByTestId("cloud-connection-test-button")).toBeDisabled();
    // In words too: a greyed button's tooltip never shows on a phone.
    expect(
      screen.getByTestId("cloud-connection-test-missing"),
    ).toHaveTextContent("Fill in Role ARN to test.");
  });

  test("runs by itself once its step is open - not before, not twice, not while a setting is missing", async () => {
    const runTest: MockFunction = getJestMockFunction().mockResolvedValue(PASS);
    const draw: (props: {
      autoStart: boolean;
      disabledReason?: string;
    }) => React.ReactElement = (props: {
      autoStart: boolean;
      disabledReason?: string;
    }): React.ReactElement => {
      return (
        <CloudConnectionTestPanel
          definition={AWS}
          readIntervalInMinutes={10}
          runTest={runTest as never}
          autoStart={props.autoStart}
          {...(props.disabledReason
            ? { disabledReason: props.disabledReason }
            : {})}
        />
      );
    };

    const { rerender } = render(draw({ autoStart: false }));

    // Drawn before its step is open: nothing runs.
    expect(runTest).not.toHaveBeenCalled();

    // Its step opens, but a setting is still missing: nothing runs.
    await act(async () => {
      rerender(
        draw({ autoStart: true, disabledReason: "Fill in Role ARN to test." }),
      );
    });
    expect(runTest).not.toHaveBeenCalled();

    // Nothing missing: it runs, once.
    await act(async () => {
      rerender(draw({ autoStart: true }));
    });

    expect(
      await screen.findByTestId("cloud-connection-test-pass"),
    ).toBeInTheDocument();
    expect(runTest).toHaveBeenCalledTimes(1);

    await act(async () => {
      rerender(draw({ autoStart: true }));
    });
    expect(runTest).toHaveBeenCalledTimes(1);
  });

  test("a pass: what was found, by service and region, the accounts, and what reading costs", async () => {
    const runTest: MockFunction = getJestMockFunction().mockResolvedValue(PASS);

    render(
      <CloudConnectionTestPanel
        definition={AWS}
        readIntervalInMinutes={10}
        runTest={runTest as never}
      />,
    );

    await clickTest();

    const answer: HTMLElement = await screen.findByTestId(
      "cloud-connection-test-pass",
    );

    expect(runTest).toHaveBeenCalledTimes(1);
    expect(answer).toHaveTextContent(
      "It works. Here is what OneUptime found to monitor.",
    );
    expect(screen.getByTestId("cloud-test-found")).toHaveTextContent(
      "7 resources",
    );
    expect(screen.getByTestId("cloud-test-found")).toHaveTextContent(
      "A quick look. The first read finds every resource.",
    );
    expect(screen.getByTestId("cloud-resource-groups-types")).toHaveTextContent(
      getCloudResourceTypeLabel(CloudProvider.AWS, "AWS::EC2::Instance"),
    );
    expect(
      screen.getByTestId("cloud-resource-groups-regions"),
    ).toHaveTextContent("us-east-1");
    // What it read, in AWS's own word for it.
    expect(
      screen.getByTestId("cloud-resource-groups-accounts"),
    ).toHaveTextContent("Account: 123456789012");
    expect(screen.getByTestId("cloud-test-cost")).toHaveTextContent(
      "Reading these every 10 minutes costs about $",
    );
    // The cloud's own words stay out of a pass.
    expect(
      screen.queryByTestId("cloud-connection-test-details"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("cloud-connection-test-button"),
    ).toHaveTextContent("Test again");
  });

  test("a failure: what to fix, and the cloud's own answer apart", async () => {
    render(
      <CloudConnectionTestPanel
        definition={AZURE}
        readIntervalInMinutes={5}
        runTest={
          getJestMockFunction().mockResolvedValue({
            provider: CloudProvider.Azure,
            status: "fail",
            message: "AADSTS7000215: Invalid client secret provided.",
            failureKind: CloudConnectionFailureKind.Authentication,
            durationMs: 50,
          }) as never
        }
      />,
    );

    await clickTest();

    const answer: HTMLElement = await screen.findByTestId(
      "cloud-connection-test-fail",
    );

    expect(answer).toHaveTextContent("The key or secret was not accepted.");
    expect(answer).toHaveTextContent("Copy everything the command printed");
    // The cloud's own answer, folded under Details (#7268).
    expect(answer).not.toHaveTextContent("AADSTS7000215");

    fireEvent.click(screen.getByTestId("cloud-connection-test-details-toggle"));

    expect(
      screen.getByTestId("cloud-connection-test-details-words"),
    ).toHaveTextContent("AADSTS7000215: Invalid client secret provided.");
    expect(screen.queryByTestId("cloud-test-found")).not.toBeInTheDocument();
  });

  test("works but found nothing: a warning that says where resources come from", async () => {
    render(
      <CloudConnectionTestPanel
        definition={GCP}
        readIntervalInMinutes={5}
        runTest={
          getJestMockFunction().mockResolvedValue({
            provider: CloudProvider.GCP,
            status: "warn",
            message: "Signed in to acme-prod; nothing reports metrics yet.",
            resourceCount: 0,
            durationMs: 50,
          }) as never
        }
      />,
    );

    await clickTest();

    expect(
      await screen.findByTestId("cloud-connection-test-warn"),
    ).toHaveTextContent(
      "It works, but OneUptime found no resources to monitor yet.",
    );
    expect(screen.queryByTestId("cloud-test-cost")).not.toBeInTheDocument();
  });

  test("a request that fails is said as an error", async () => {
    render(
      <CloudConnectionTestPanel
        definition={GCP}
        readIntervalInMinutes={5}
        runTest={
          getJestMockFunction().mockRejectedValue(
            new Error("Network Error"),
          ) as never
        }
      />,
    );

    await clickTest();

    expect(
      await screen.findByTestId("cloud-connection-test-error"),
    ).toHaveTextContent("Network Error");
  });
});

describe("a saved connection's test, from the list", () => {
  function saved(): CloudConnection {
    const connection: CloudConnection = new CloudConnection();
    connection._id = "20000000-0000-4000-8000-000000000001";
    connection.name = "AWS 123456789012";
    connection.provider = CloudProvider.AWS;
    connection.config = { readIntervalInMinutes: "10" };
    return connection;
  }

  test("runs as the dialog opens, once, for that connection - and says so while it runs", async () => {
    let answer: (
      value: HTTPResponse<JSONObject> | HTTPErrorResponse,
    ) => void = (): void => {};
    const post: jest.Spied<typeof API.post> = jest
      .spyOn(API, "post")
      .mockImplementation(
        (): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
          return new Promise(
            (
              resolve: (
                value: HTTPResponse<JSONObject> | HTTPErrorResponse,
              ) => void,
            ) => {
              answer = resolve;
            },
          );
        },
      );

    await act(async () => {
      render(
        <CloudConnectionTestDialog
          connection={saved()}
          onClose={getJestMockFunction()}
        />,
      );
    });

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialog).toHaveTextContent("Test AWS 123456789012");
    expect(
      within(dialog).getByTestId("cloud-connection-test-running"),
    ).toHaveTextContent("Testing…");
    // Test again waits for the test that runs.
    expect(
      within(dialog).getByTestId("cloud-connection-test-button"),
    ).toBeDisabled();
    expect(post).toHaveBeenCalledTimes(1);
    expect(post.mock.calls[0]![0].url.toString()).toMatch(
      /\/cloud-connection\/test$/,
    );
    expect(post.mock.calls[0]![0].data).toEqual({
      connectionId: "20000000-0000-4000-8000-000000000001",
    });

    await act(async () => {
      answer(testAnswer(PASS));
    });

    expect(
      await within(dialog).findByTestId("cloud-connection-test-pass"),
    ).toHaveTextContent("Account: 123456789012");
    expect(
      within(dialog).queryByTestId("cloud-connection-test-running"),
    ).not.toBeInTheDocument();
    // Only the answer: the form's "Test the connection" header is not drawn.
    expect(dialog).not.toHaveTextContent("Nothing is kept until you connect.");
  });

  test("Test again sits in the footer beside Close, and runs the test again", async () => {
    const post: jest.Spied<typeof API.post> = jest
      .spyOn(API, "post")
      .mockResolvedValue(testAnswer(PASS));
    const onClose: MockFunction = getJestMockFunction();

    await act(async () => {
      render(
        <CloudConnectionTestDialog connection={saved()} onClose={onClose} />,
      );
    });

    const footer: HTMLElement = screen.getByTestId("modal-footer");
    const again: HTMLElement = await within(footer).findByTestId(
      "cloud-connection-test-button",
    );

    await waitFor(() => {
      expect(again).toBeEnabled();
    });
    expect(again).toHaveTextContent("Test again");
    expect(within(footer).getByText("Close")).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(again);
    });

    expect(post).toHaveBeenCalledTimes(2);

    await act(async () => {
      fireEvent.click(within(footer).getByText("Close"));
    });

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test("a failed request is said as an error, and can be tried again", async () => {
    getJestSpyOn(API, "post").mockRejectedValue(new Error("Network Error"));

    await act(async () => {
      render(
        <CloudConnectionTestDialog
          connection={saved()}
          onClose={getJestMockFunction()}
        />,
      );
    });

    expect(
      await screen.findByTestId("cloud-connection-test-error"),
    ).toHaveTextContent("Network Error");
    expect(screen.getByTestId("cloud-connection-test-button")).toBeEnabled();
  });
});

describe("the resources at a glance", () => {
  const types: Array<{ type: string; count: number }> = [
    { type: "Microsoft.Compute/virtualMachines", count: 9 },
    { type: "Microsoft.Sql/servers/databases", count: 4 },
    { type: "Microsoft.Web/sites", count: 3 },
    { type: "Microsoft.Storage/storageAccounts", count: 2 },
    { type: "Microsoft.Network/loadBalancers", count: 1 },
  ];

  test("the accounts read, in the cloud's own word for them", () => {
    render(
      <CloudResourceGroups
        provider={CloudProvider.Azure}
        resourceTypes={types}
        regions={[{ region: "westeurope", count: 19 }]}
        accounts={["sub-1"]}
      />,
    );

    expect(
      screen.getByTestId("cloud-resource-groups-accounts"),
    ).toHaveTextContent("Subscription: sub-1");
  });

  test("every service and every region, by their counts", () => {
    render(
      <CloudResourceGroups
        provider={CloudProvider.Azure}
        resourceTypes={types}
        regions={[
          { region: "westeurope", count: 18 },
          { region: "", count: 1 },
        ]}
      />,
    );

    expect(
      within(screen.getByTestId("cloud-resource-groups-types")).getAllByRole(
        "listitem",
      ),
    ).toHaveLength(5);
    expect(screen.getByTestId("cloud-resource-groups")).toHaveTextContent(
      "By service",
    );
    // A resource with no region is counted, not listed as a region.
    expect(
      within(screen.getByTestId("cloud-resource-groups-regions")).getAllByRole(
        "listitem",
      ),
    ).toHaveLength(1);
  });
});

describe("the way in from an empty All Resources", () => {
  test("a tile opens that cloud's form on Cloud > Connect", () => {
    getJestSpyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: true,
    } as PermissionGateResult);
    const navigate: jest.Spied<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    render(<CloudConnectCallout />);

    expect(screen.getByTestId("cloud-connect-callout")).toHaveTextContent(
      "Connect a cloud account",
    );

    fireEvent.click(screen.getByTestId("cloud-connection-tile-azure"));

    expect(navigate).toHaveBeenCalledTimes(1);
    expect((navigate.mock.calls[0]![0] as Route).toString()).toBe(
      `/dashboard/${PROJECT_ID}/cloud/connect?cloud=azure`,
    );
  });

  test("whoever may not connect sees the tiles greyed", () => {
    getJestSpyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: "Ask a Project Admin to connect a cloud account.",
    } as PermissionGateResult);

    render(<CloudConnectCallout />);

    expect(screen.getByTestId("cloud-connection-tile-aws")).toBeDisabled();
  });

  /*
   * A list fills in on its own; Costs and Savings are not lists, and say
   * what shows on them once an account is read.
   */
  test("a list's callout says the list fills in; Costs' and Savings' say what shows there", () => {
    getJestSpyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: true,
    } as PermissionGateResult);

    render(<CloudConnectCallout />);
    expect(screen.getByTestId("cloud-connect-callout")).toHaveTextContent(
      CLOUD_CONNECT_CALLOUT_DESCRIPTION,
    );
    expect(CLOUD_CONNECT_CALLOUT_DESCRIPTION).toContain("This list");

    cleanup();
    render(
      <CloudConnectCallout
        description={CLOUD_CONNECT_CALLOUT_SPEND_DESCRIPTION}
      />,
    );
    const spend: HTMLElement = screen.getByTestId("cloud-connect-callout");
    expect(spend).toHaveTextContent(CLOUD_CONNECT_CALLOUT_SPEND_DESCRIPTION);
    expect(spend).not.toHaveTextContent("This list");
    expect(CLOUD_CONNECT_CALLOUT_SPEND_DESCRIPTION).toBe(
      "Pick your cloud and run one command in its terminal. Its costs, and the ways to spend less, show here once they are read.",
    );
  });
});
