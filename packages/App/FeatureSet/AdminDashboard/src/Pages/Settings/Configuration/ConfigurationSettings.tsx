import { fetchConfiguration } from "./ConfigurationApi";
import ConfigurationGroupTable, {
  ConfigurationColumn,
} from "./ConfigurationGroupTable";
import {
  ConfigurationAnswer,
  ConfigurationGroup,
  ConfigurationRoleValue,
  ConfigurationRow,
} from "Common/Types/Configuration/ConfigurationAnswer";
import Route from "Common/Types/API/Route";
import Card from "Common/UI/Components/Card/Card";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Input from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * Admin Dashboard > Settings > Configuration (#12880): every setting the
 * server runs with, grouped as the settings reference groups them, each
 * with its value, where that comes from, whether OneUptime could read it,
 * what a change needs and the exact line that changes it on this server.
 * Where OneUptime's processes do not all run with the same value, its
 * value in each role. A secret is only set, a placeholder or unset: the
 * server never sends its value (App/API/AdminConfiguration.ts).
 *
 * A link to a setting's row is this page's address with #NAME: OneUptime
 * Health's findings about a setting link to it, and the page then shows
 * every setting and marks that one.
 */

/*
 * A row is worth showing while the page shows only what was changed or is
 * worth a look: a value other than its default (config.env sets every
 * setting it was copied with, so where a value comes from does not say
 * that), one OneUptime could not read, one that differs between roles, or
 * a secret that is not set.
 */
const isWorthShowing: (row: ConfigurationRow) => boolean = (
  row: ConfigurationRow,
): boolean => {
  if (row.warning !== null || row.roles.length > 0) {
    return true;
  }

  if (row.isSecret) {
    return row.secretState !== "set";
  }

  // No value and no default are the same: nothing set.
  return (row.value || "") !== (row.defaultValue || "");
};

const ConfigurationSettings: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const [answer, setAnswer] = useState<ConfigurationAnswer | null>(null);
  const [error, setError] = useState<string>("");
  const [search, setSearch] = useState<string>("");
  const linked: string = decodeURIComponent(
    (window.location.hash || "").replace(/^#/, ""),
  );
  const [showsEverySetting, setShowsEverySetting] = useState<boolean>(
    Boolean(linked),
  );

  useEffect(() => {
    fetchConfiguration()
      .then((fetched: ConfigurationAnswer) => {
        setAnswer(fetched);
      })
      .catch((err: unknown) => {
        setError(API.getFriendlyErrorMessage(err as Error));
      });
  }, []);

  useEffect(() => {
    if (answer && linked) {
      const row: HTMLElement | null = document.getElementById(linked);

      if (row) {
        row.scrollIntoView({ block: "center" });
      }
    }
  }, [answer]);

  if (error) {
    return (
      <Card title={t("pages.settings.configuration.cardTitle")}>
        <ErrorMessage message={error} />
      </Card>
    );
  }

  if (!answer) {
    return <PageSkeleton />;
  }

  const isKubernetes: boolean = answer.installKind === "kubernetes";
  const words: string = search.trim().toUpperCase();
  const shown: Array<ConfigurationRow> = answer.settings.filter(
    (row: ConfigurationRow): boolean => {
      if (words) {
        return row.name.includes(words);
      }

      return showsEverySetting || isWorthShowing(row);
    },
  );

  const sourceOf: (row: ConfigurationRow) => string = (
    row: ConfigurationRow,
  ): string => {
    if (row.source === "admin-dashboard") {
      return t("pages.settings.configuration.sourceAdminDashboard");
    }

    if (row.source === "environment") {
      return row.readFrom
        ? t("pages.settings.configuration.sourceEnvironmentAs", {
            name: row.readFrom,
          })
        : t("pages.settings.configuration.sourceEnvironment");
    }

    return t("pages.settings.configuration.sourceDefault");
  };

  const valueOf: (row: ConfigurationRow) => ReactElement = (
    row: ConfigurationRow,
  ): ReactElement => {
    if (row.isSecret) {
      const state: string =
        row.secretState === "set"
          ? t("pages.settings.configuration.secretSet")
          : row.secretState === "placeholder"
            ? t("pages.settings.configuration.secretPlaceholder")
            : t("pages.settings.configuration.secretUnset");

      return <span className="italic text-gray-600">{state}</span>;
    }

    if (row.value === null) {
      return (
        <span className="italic text-gray-500">
          {t("pages.settings.configuration.noValue")}
        </span>
      );
    }

    return <code className="break-all text-gray-900">{row.value}</code>;
  };

  const restartOf: (row: ConfigurationRow) => string = (
    row: ConfigurationRow,
  ): string => {
    if (row.restart === "live") {
      return t("pages.settings.configuration.appliesLive");
    }

    if (row.restart === "recreate") {
      return t("pages.settings.configuration.needsMoreThanRestart");
    }

    return isKubernetes
      ? t("pages.settings.configuration.needsHelmUpgrade")
      : answer.installKind.startsWith("docker-compose")
        ? t("pages.settings.configuration.needsNpmStart")
        : t("pages.settings.configuration.needsRestart");
  };

  /*
   * What a change needs, linked to where it is made: the guide, when a
   * restart is not enough, or the Admin Dashboard page that holds a value
   * that applies live.
   */
  const restartCellOf: (row: ConfigurationRow) => ReactElement = (
    row: ConfigurationRow,
  ): ReactElement => {
    if (row.guide) {
      return (
        <Link
          to={new Route(row.guide)}
          openInNewTab={true}
          className="block text-xs text-indigo-600 hover:underline"
        >
          {restartOf(row)}
        </Link>
      );
    }

    if (row.restart === "live" && row.page) {
      return (
        <Link
          to={new Route(row.page)}
          className="block text-xs text-indigo-600 hover:underline"
        >
          {restartOf(row)}
        </Link>
      );
    }

    return <div className="text-xs text-gray-700">{restartOf(row)}</div>;
  };

  const rolesOf: (roles: Array<ConfigurationRoleValue>) => ReactElement = (
    roles: Array<ConfigurationRoleValue>,
  ): ReactElement => {
    return (
      <div className="mt-2 rounded border border-amber-300 bg-amber-50 p-2 text-xs text-amber-900">
        <div className="font-medium">
          {t("pages.settings.configuration.differsBetweenRoles")}
        </div>
        <ul className="mt-1 space-y-0.5">
          {roles.map((role: ConfigurationRoleValue): ReactElement => {
            return (
              <li key={`${role.role}-${role.value || ""}`}>
                <span className="font-medium">{role.role}</span>:{" "}
                <code>
                  {role.value === null
                    ? t("pages.settings.configuration.noValue")
                    : role.value}
                </code>{" "}
                <span className="text-amber-700">
                  ({role.hosts.join(", ")})
                </span>
              </li>
            );
          })}
        </ul>
      </div>
    );
  };

  const columns: Array<ConfigurationColumn> = [
    {
      id: "setting",
      title: t("pages.settings.configuration.columnSetting"),
      kind: ColumnWidthKind.Name,
      getCell: (row: ConfigurationRow): ReactElement => {
        return (
          <>
            <code className="font-medium text-gray-900">{row.name}</code>
            {row.description ? (
              <div className="mt-1 max-w-md text-xs text-gray-500">
                {row.description}
              </div>
            ) : (
              <></>
            )}
          </>
        );
      },
    },
    {
      id: "value",
      title: t("pages.settings.configuration.columnValue"),
      kind: ColumnWidthKind.Prose,
      getCell: (row: ConfigurationRow): ReactElement => {
        return (
          <>
            {valueOf(row)}
            {row.restart === "live" && row.page ? (
              <div className="mt-1 max-w-md text-xs text-gray-500">
                {row.isReadOnce
                  ? t("pages.settings.configuration.startingValueReadOnce")
                  : t("pages.settings.configuration.startingValue")}
              </div>
            ) : (
              <></>
            )}
            {row.warning ? (
              <div className="mt-1 max-w-md text-xs text-red-700">
                {row.warning}
              </div>
            ) : (
              <div className="mt-1 text-xs text-green-700">
                {t("pages.settings.configuration.valid")}
              </div>
            )}
            {row.roles.length > 0 ? rolesOf(row.roles) : <></>}
          </>
        );
      },
    },
    {
      id: "source",
      title: t("pages.settings.configuration.columnSource"),
      kind: ColumnWidthKind.Text,
      getCell: (row: ConfigurationRow): ReactElement => {
        return <span className="text-gray-700">{sourceOf(row)}</span>;
      },
    },
    {
      id: "change",
      title: t("pages.settings.configuration.columnChange"),
      kind: ColumnWidthKind.Prose,
      getCell: (row: ConfigurationRow): ReactElement => {
        return (
          <>
            {restartCellOf(row)}
            <code className="mt-1 block max-w-md break-all text-xs text-gray-600">
              {row.change}
            </code>
          </>
        );
      },
    },
  ];

  const groupTable: (group: ConfigurationGroup) => ReactElement | null = (
    group: ConfigurationGroup,
  ): ReactElement | null => {
    const rows: Array<ConfigurationRow> = shown.filter(
      (row: ConfigurationRow): boolean => {
        return row.group === group.id;
      },
    );

    if (rows.length === 0) {
      return null;
    }

    return (
      <ConfigurationGroupTable
        key={group.id}
        title={group.title}
        rows={rows}
        columns={columns}
        linked={linked}
      />
    );
  };

  return (
    <>
      <Card
        title={t("pages.settings.configuration.cardTitle")}
        description={t("pages.settings.configuration.cardDescription")}
      >
        <div className="space-y-4">
          <Input
            placeholder={t("pages.settings.configuration.searchPlaceholder")}
            isPlaceholderTranslated={true}
            isSearchOrFilter={true}
            value={search}
            onChange={(value: string) => {
              setSearch(value);
            }}
          />
          <Toggle
            title={t("pages.settings.configuration.showEverySetting")}
            description={t(
              "pages.settings.configuration.showEverySettingDescription",
            )}
            value={showsEverySetting}
            onChange={(value: boolean) => {
              setShowsEverySetting(value);
            }}
          />
          {!answer.hasRoles ? (
            <div className="text-xs text-gray-500">
              {t("pages.settings.configuration.noRolesYet")}
            </div>
          ) : (
            <></>
          )}
          {shown.length === 0 ? (
            <p className="text-sm text-gray-600">
              {words
                ? t("pages.settings.configuration.noSettingMatches")
                : t("pages.settings.configuration.everySettingAtDefault")}
            </p>
          ) : (
            <></>
          )}
          <div className="flex flex-wrap gap-2">
            <CopyTextButton
              textToBeCopied={answer.copyAsConfigEnv}
              label={t("pages.settings.configuration.copyAsConfigEnv")}
            />
            <CopyTextButton
              textToBeCopied={answer.copyAsValuesYaml}
              label={t("pages.settings.configuration.copyAsValuesYaml")}
            />
          </div>
        </div>
      </Card>
      {answer.groups.map(groupTable)}
    </>
  );
};

export default ConfigurationSettings;
