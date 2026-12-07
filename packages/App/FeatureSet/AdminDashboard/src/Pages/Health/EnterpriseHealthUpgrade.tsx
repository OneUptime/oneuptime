import EnterpriseFeatureUpgrade from "../../Components/EnterpriseEdition/EnterpriseFeatureUpgrade";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Link from "Common/UI/Components/Link/Link";
import { translationKey } from "Common/Types/Translator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  featureName: string;
  featureDescription: string;
  /*
   * The reminder that the Community tools stay reachable. On by default; off
   * where the upsell is one section of a page that already shows them.
   */
  showEveryEditionNote?: boolean | undefined;
}

const ENTERPRISE_OVERVIEW_URL: string =
  "https://oneuptime.com/enterprise/overview";

export const ENTERPRISE_HEALTH_NOTE_DESCRIPTION: string = translationKey(
  "Live PostgreSQL, ClickHouse cluster and Valkey health, background queues, telemetry ingestion and the query console are part of the OneUptime Enterprise Edition.",
);

export const ENTERPRISE_HEALTH_NOTE_LINK: string = translationKey(
  "Learn about Enterprise Edition",
);

export const EVERY_EDITION_HEALTH_NOTE: string = translationKey(
  "ClickHouse capacity, the instance log, Diagnostic Logs, Global Probes, Migrations and the Support Bundle work on the Community Edition too — find them in the menu on the left.",
);

/*
 * Shared "this is an Enterprise feature" screen for the OneUptime Health pages
 * whose content is an Enterprise feature (live datastore health, background
 * queues, telemetry ingestion, the query console). Keeping the benefits list
 * in one place keeps every gated page consistent. The note reminds Community
 * operators that the Community tools (ClickHouse capacity and pruning, the
 * instance log, the diagnostic logs, probes, migrations, the support bundle)
 * remain reachable from the side menu, so no Health page is a dead-end
 * paywall for them.
 */
const EnterpriseHealthUpgrade: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <div>
      <EnterpriseFeatureUpgrade
        title="OneUptime Health"
        description="Operational health of this OneUptime instance."
        featureName={props.featureName}
        featureDescription={props.featureDescription}
        benefits={[
          {
            icon: IconProp.Activity,
            title: "Live component health",
            subtitle:
              "Postgres, ClickHouse, Valkey and queue health at a glance.",
          },
          {
            icon: IconProp.Database,
            title: "Datastore health alerts",
            subtitle:
              "PostgreSQL and Valkey storage, connection and memory alerts before you run out.",
          },
          {
            icon: IconProp.Terminal,
            title: "Query console",
            subtitle:
              "Run ad-hoc Postgres, ClickHouse and Valkey queries from the dashboard.",
          },
          {
            icon: IconProp.List,
            // The recent logs are every edition's (#12830).
            title: "Diagnostics",
            subtitle: "Datastore diagnostics and job backlogs in one place.",
          },
        ]}
      />
      {props.showEveryEditionNote === false ? (
        <></>
      ) : (
        <Alert
          type={AlertType.INFO}
          strongTitle="Available on every edition"
          title={EVERY_EDITION_HEALTH_NOTE}
          className="mt-5"
        />
      )}
    </div>
  );
};

/*
 * The compact version, for the Health landing page on the Community Edition:
 * the page itself is useful there (what needs attention, ClickHouse
 * capacity), so the Enterprise part is one quiet line at its end (#12795),
 * with a link to read more. Not a card, and no button: the page's one
 * button is What needs attention's Re-check.
 */
export const EnterpriseHealthNote: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <p
      className="mt-6 text-sm text-gray-500"
      data-testid="enterprise-health-note"
    >
      {translator.translateTemplate(ENTERPRISE_HEALTH_NOTE_DESCRIPTION)}{" "}
      <Link
        to={URL.fromString(ENTERPRISE_OVERVIEW_URL)}
        openInNewTab={true}
        className="text-indigo-600 hover:underline"
      >
        {translator.translateTemplate(ENTERPRISE_HEALTH_NOTE_LINK)}
      </Link>
    </p>
  );
};

export default EnterpriseHealthUpgrade;
