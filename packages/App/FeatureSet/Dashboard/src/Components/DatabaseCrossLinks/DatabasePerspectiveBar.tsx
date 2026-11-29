import AppLink from "../AppLink/AppLink";
import {
  DatabasePerspective,
  DatabasePerspectiveTarget,
  ResolvedDatabaseCrossLinks,
  resolveCrossLinksForCloudDatabase,
  resolveCrossLinksForDatabaseServer,
  resolveCrossLinksForDataStore,
} from "./ResolveDatabaseCrossLinks";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Unified 1-click perspective switcher for a database (#11677): lets a user
 * jump seamlessly between Engine Performance (Databases), Data Quality (Data
 * Observability), Data Security (PII & Posture), and Cloud Infrastructure
 * (RDS / Cloud SQL / Azure SQL) without feeling like four separate products.
 *
 * Hidden automatically when no sibling perspective matches this database.
 */

export type DatabasePerspectiveSource =
  | {
      active: "performance";
      databaseServerId: ObjectID;
      name: string;
      dbSystem?: string | null | undefined;
      serverAddress?: string | null | undefined;
      endpoints?: Array<string> | undefined;
    }
  | {
      active: "quality" | "security";
      dataStoreId: ObjectID;
      name: string;
      kind?: string | null | undefined;
      family?: string | null | undefined;
      databaseServerId?: ObjectID | string | null | undefined;
      tableHealthDatabaseServerId?: ObjectID | string | null | undefined;
      cloudResourceId?: ObjectID | string | null | undefined;
      providerResourceId?: string | null | undefined;
      isTableHealthEnabled?: boolean | undefined;
      databaseServerName?: string | null | undefined;
    }
  | {
      active: "cloud";
      cloudResourceId: ObjectID;
      name: string;
      cloudResourceType?: string | null | undefined;
      providerResourceId?: string | null | undefined;
      cloudEndpoints?: unknown;
    };

export interface DatabasePerspectiveBarProps {
  source: DatabasePerspectiveSource;
  className?: string | undefined;
}

interface PerspectiveItemConfig {
  key: DatabasePerspective;
  label: string;
  icon: IconProp;
  testId: string;
}

const PERSPECTIVE_ITEMS: ReadonlyArray<PerspectiveItemConfig> = [
  {
    key: "performance",
    label: translationKey("Engine Performance"),
    icon: IconProp.Database,
    testId: "database-perspective-performance",
  },
  {
    key: "quality",
    label: translationKey("Data Quality"),
    icon: IconProp.TableCells,
    testId: "database-perspective-quality",
  },
  {
    key: "security",
    label: translationKey("Data Security"),
    icon: IconProp.ShieldCheck,
    testId: "database-perspective-security",
  },
  {
    key: "cloud",
    label: translationKey("Cloud Infrastructure"),
    icon: IconProp.Cloud,
    testId: "database-perspective-cloud",
  },
];

function getSourceDependencyKey(source: DatabasePerspectiveSource): string {
  switch (source.active) {
    case "performance":
      return `perf:${source.databaseServerId.toString()}:${source.name}:${source.serverAddress || ""}:${(source.endpoints || []).join(",")}`;
    case "quality":
    case "security":
      return `${source.active}:${source.dataStoreId.toString()}:${source.name}:${source.databaseServerId?.toString() || ""}:${source.tableHealthDatabaseServerId?.toString() || ""}:${source.cloudResourceId?.toString() || ""}:${String(Boolean(source.isTableHealthEnabled))}`;
    case "cloud":
      return `cloud:${source.cloudResourceId.toString()}:${source.name}:${source.providerResourceId || ""}`;
  }
}

const DatabasePerspectiveBar: FunctionComponent<DatabasePerspectiveBarProps> = (
  props: DatabasePerspectiveBarProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [links, setLinks] = useState<ResolvedDatabaseCrossLinks | null>(null);
  const depKey: string = getSourceDependencyKey(props.source);

  useEffect(() => {
    let ignore: boolean = false;

    const resolve: () => Promise<ResolvedDatabaseCrossLinks> =
      async (): Promise<ResolvedDatabaseCrossLinks> => {
        const src: DatabasePerspectiveSource = props.source;
        switch (src.active) {
          case "performance":
            return await resolveCrossLinksForDatabaseServer({
              databaseServerId: src.databaseServerId,
              name: src.name,
              dbSystem: src.dbSystem,
              serverAddress: src.serverAddress,
              endpoints: src.endpoints,
            });
          case "quality":
          case "security":
            return await resolveCrossLinksForDataStore({
              dataStoreId: src.dataStoreId,
              active: src.active,
              name: src.name,
              kind: src.kind,
              family: src.family,
              databaseServerId: src.databaseServerId,
              tableHealthDatabaseServerId: src.tableHealthDatabaseServerId,
              cloudResourceId: src.cloudResourceId,
              providerResourceId: src.providerResourceId,
              isTableHealthEnabled: src.isTableHealthEnabled,
              databaseServerName: src.databaseServerName,
            });
          case "cloud":
            return await resolveCrossLinksForCloudDatabase({
              cloudResourceId: src.cloudResourceId,
              name: src.name,
              cloudResourceType: src.cloudResourceType,
              providerResourceId: src.providerResourceId,
              cloudEndpoints: src.cloudEndpoints,
            });
        }
      };

    resolve()
      .then((resolved: ResolvedDatabaseCrossLinks) => {
        if (!ignore) {
          setLinks(resolved);
        }
      })
      .catch(() => {
        // Cross-links are best-effort; never interrupt the database page.
      });

    return () => {
      ignore = true;
    };
  }, [depKey]);

  if (!links) {
    return <></>;
  }

  const availableItems: Array<{
    config: PerspectiveItemConfig;
    target: DatabasePerspectiveTarget;
  }> = [];

  for (const config of PERSPECTIVE_ITEMS) {
    const target: DatabasePerspectiveTarget | undefined = links[config.key];
    if (target) {
      availableItems.push({ config, target });
    }
  }

  // Only render when this database has at least one sibling perspective to jump to.
  if (availableItems.length < 2) {
    return <></>;
  }

  return (
    <nav
      aria-label={translator.translateText("Database views")}
      data-testid="database-perspective-bar"
      className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border border-gray-200 bg-white px-4 py-2.5 shadow-xs ${props.className || ""}`}
    >
      <span className="text-xs font-medium text-gray-500">
        {translator.translateText("Switch database view")}
      </span>
      <div className="flex flex-wrap items-center gap-1.5">
        {availableItems.map(
          (entry: {
            config: PerspectiveItemConfig;
            target: DatabasePerspectiveTarget;
          }): ReactElement => {
            const { config, target } = entry;
            const isActive: boolean = config.key === props.source.active;

            if (isActive) {
              return (
                <span
                  key={config.key}
                  aria-current="page"
                  data-testid={config.testId}
                  className="inline-flex items-center gap-1.5 rounded-md bg-indigo-50 px-2.5 py-1 text-xs font-semibold text-indigo-700 ring-1 ring-inset ring-indigo-200"
                >
                  <Icon icon={config.icon} className="h-3.5 w-3.5 shrink-0" />
                  <span>{translator.translateText(config.label)}</span>
                </span>
              );
            }

            return (
              <AppLink
                key={config.key}
                to={target.route}
                dataTestId={config.testId}
                className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium text-gray-700 hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              >
                <Icon
                  icon={config.icon}
                  className="h-3.5 w-3.5 shrink-0 text-gray-500"
                />
                <span>{translator.translateText(config.label)}</span>
              </AppLink>
            );
          },
        )}
      </div>
    </nav>
  );
};

export default DatabasePerspectiveBar;
