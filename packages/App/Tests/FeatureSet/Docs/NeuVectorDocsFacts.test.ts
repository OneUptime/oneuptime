import { NEUVECTOR } from "./IntegrationsDocsPages";
import {
  bold,
  englishPage,
  tableWithHeader,
} from "./InventoryAndApiDocsSupport";
import { definitionOf, fieldsOf } from "./SecurityConnectionsDocsSupport";
import { describe, expect, it } from "@jest/globals";
import { SECURITY_EVENTS_INGEST_PATH } from "Common/Types/SecurityEvent/Connectors/PushedConnectionAddress";
import { ConnectorField } from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  NEUVECTOR_WEBHOOK_BASIC_AUTH_USERNAME,
  NEUVECTOR_WEBHOOK_NAME,
  NEUVECTOR_WEBHOOK_TYPE,
  getNeuVectorAlertsAddress,
} from "Common/Types/SecurityEvent/NeuVector/NeuVectorNotification";
import {
  SecurityPlaybookActionType,
  getSecurityPlaybookAction,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookAction";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import fs from "fs";
import path from "path";

/*
 * Holds the NeuVector integration page (#11811) to the code that ships:
 * every catalog setting by its exact title, the webhook URL and Basic Auth
 * credentials Send alerts hands out, the playbook action titles, and
 * presence across every Docs language.
 */

function page(): string {
  return englishPage(NEUVECTOR);
}

describe("the NeuVector integration page", () => {
  it("names every setting of the connection, as the catalog titles it, in its settings table", () => {
    const rows: Array<Array<string>> = tableWithHeader(page(), "Setting");

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(
      fieldsOf(SecurityEventConnectorProvider.NeuVector).map(
        (field: ConnectorField): string => {
          return bold(field.title);
        },
      ),
    );
  });

  it("opens Connections from the Products menu, picks NeuVector by its title, and tests settings before saving", () => {
    expect(page()).toContain(
      `${bold("Products → Security Events → Connections")} (\`/dashboard/{projectId}/security-events/connections\`)`,
    );
    expect(page()).toContain(
      `click ${bold("Add connection")}, choose ${bold(definitionOf(SecurityEventConnectorProvider.NeuVector).title)}`,
    );
    expect(page()).toContain(
      `Click ${bold("Test these settings")} under ${bold("Test before saving")}.`,
    );
  });

  it("documents the exact webhook name, type, URL and Basic Auth username Send alerts displays", () => {
    const expectedUrl: string = getNeuVectorAlertsAddress({
      ingestUrl: `https://oneuptime.com${SECURITY_EVENTS_INGEST_PATH}`,
      connectionId: "YOUR_CONNECTION_ID",
    });

    expect(page()).toContain(`| Name | \`${NEUVECTOR_WEBHOOK_NAME}\` |`);
    expect(page()).toContain(`| Type | \`${NEUVECTOR_WEBHOOK_TYPE}\` |`);
    expect(page()).toContain(`| URL | \`${expectedUrl}\` |`);
    expect(page()).toContain(
      `| Username | \`${NEUVECTOR_WEBHOOK_BASIC_AUTH_USERNAME}\` |`,
    );
  });

  it("names the NeuVector playbook containment actions exactly as the Dashboard titles them", () => {
    const quarantineTitle: string =
      getSecurityPlaybookAction(
        SecurityPlaybookActionType.QuarantineNeuVectorWorkload,
      )?.title || "";
    const releaseTitle: string =
      getSecurityPlaybookAction(
        SecurityPlaybookActionType.UnquarantineNeuVectorWorkload,
      )?.title || "";

    expect(quarantineTitle).toBeTruthy();
    expect(releaseTitle).toBeTruthy();
    expect(page()).toContain(bold(quarantineTitle));
    expect(page()).toContain(bold(releaseTitle));
  });

  it("ships a translated page in every Docs language", () => {
    const docsContentRoot: string = path.join(
      __dirname,
      "..",
      "..",
      "..",
      "FeatureSet",
      "Docs",
      "Content",
    );

    for (const lang of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const filePath: string = path.join(
        docsContentRoot,
        lang,
        "integrations",
        "neuvector.md",
      );
      expect([lang, fs.existsSync(filePath)]).toEqual([lang, true]);
    }
  });
});
