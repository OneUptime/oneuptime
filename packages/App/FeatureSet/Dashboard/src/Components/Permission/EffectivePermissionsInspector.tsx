import {
  EffectiveLevel,
  EffectivePermissionRowInput,
  EffectivePermissionsSummary,
  EffectiveTeamMembership,
  InheritedCustomRoleRef,
  PermissionSourceRef,
  ResolvedBlockEntry,
  ResolvedGranularPermission,
  ResolvedProductAccess,
  ResolvedProductGrant,
  ResolvedWholeProjectRole,
  resolveEffectivePermissions,
} from "./EffectivePermissionsResolver";
import { ProductAccessLabelRef } from "./UnifiedProductAccess";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Color from "Common/Types/Color";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { ProductLevel } from "Common/Types/Product/ProductLevels";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Input from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";

/*
 * EFFECTIVE PERMISSIONS INSPECTOR (#11685).
 *
 * Read-only view on Users > <User> > Effective Permissions and
 * Teams > <Team> > Effective Permissions showing resolved access across
 * whole-project roles, all 39 unified products/areas, label/owned scopes,
 * inherited teams & custom roles, granular permissions, and active Block
 * permissions — explicitly naming WHICH team grants or blocks every entry.
 */

export const EFFECTIVE_PERMISSIONS_TEST_ID: string = "effective-permissions";

export interface EffectivePermissionsInspectorProps {
  mode: "user" | "team";
  isLoading: boolean;
  error?: string | undefined;
  onRefresh?: (() => void) | undefined;
  memberships?: ReadonlyArray<EffectiveTeamMembership> | undefined;
  permissionRows: ReadonlyArray<EffectivePermissionRowInput>;
}

const getLevelTone: (level: EffectiveLevel | null) => PillTone = (
  level: EffectiveLevel | null,
): PillTone => {
  if (level === "Owner" || level === ProductLevel.Admin) {
    return PillTone.Info;
  }

  if (level === ProductLevel.Member) {
    return PillTone.Success;
  }

  if (level === ProductLevel.Viewer) {
    return PillTone.Neutral;
  }

  return PillTone.Neutral;
};

const getLevelDisplayText: (level: EffectiveLevel | null) => string = (
  level: EffectiveLevel | null,
): string => {
  if (!level) {
    return "No access";
  }

  if (level === "Owner") {
    return "Project Owner";
  }

  return level;
};

const EffectivePermissionsInspector: FunctionComponent<
  EffectivePermissionsInspectorProps
> = (props: EffectivePermissionsInspectorProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [showAllProducts, setShowAllProducts] = useState<boolean>(false);

  const summary: EffectivePermissionsSummary = useMemo(() => {
    return resolveEffectivePermissions({
      memberships: props.memberships,
      permissionRows: props.permissionRows,
    });
  }, [props.memberships, props.permissionRows]);

  const tx: (value: string) => string = (value: string): string => {
    return translator.translateText(value) || value;
  };

  const renderScopeAndLabels: (
    scope: PermissionScope,
    labels: ReadonlyArray<ProductAccessLabelRef>,
  ) => ReactElement = (
    scope: PermissionScope,
    labels: ReadonlyArray<ProductAccessLabelRef>,
  ): ReactElement => {
    if (scope === PermissionScope.Owned) {
      return <Pill text="Owned resources" tone={PillTone.Warning} />;
    }

    if (scope === PermissionScope.Labels && labels.length > 0) {
      return (
        <span className="inline-flex flex-wrap items-center gap-1">
          {labels.map((label: ProductAccessLabelRef): ReactElement => {
            return (
              <Pill
                key={label.id}
                text={label.name || label.id}
                isUserContent={true}
                color={label.color ? new Color(label.color) : undefined}
                tone={label.color ? undefined : PillTone.Info}
              />
            );
          })}
        </span>
      );
    }

    return <Pill text="All resources" tone={PillTone.Neutral} />;
  };

  const renderSourceLine: (source: PermissionSourceRef) => ReactElement = (
    source: PermissionSourceRef,
  ): ReactElement => {
    const teamRoute: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.TEAM_VIEW_PERMISSIONS] as Route,
      { modelId: new ObjectID(source.teamId) },
    );

    const roleRoute: Route | null = source.customRoleId
      ? RouteUtil.populateRouteParams(
          RouteMap[PageMap.TEAM_ROLE_VIEW] as Route,
          {
            modelId: new ObjectID(source.customRoleId),
          },
        )
      : null;

    return (
      <span className="inline-flex flex-wrap items-center gap-1.5 text-xs text-gray-600">
        {props.mode === "user" ? (
          <span>
            <TranslatedSentence
              template={translationKey("via team {{team}}")}
              slots={{
                team: (
                  <Link
                    to={teamRoute}
                    className="font-medium text-indigo-700 hover:underline"
                  >
                    {source.teamName}
                  </Link>
                ),
              }}
            />
          </span>
        ) : (
          <></>
        )}
        {source.customRoleId && roleRoute ? (
          <span>
            <TranslatedSentence
              template={translationKey("via custom role {{role}}")}
              slots={{
                role: (
                  <Link
                    to={roleRoute}
                    className="font-medium text-indigo-700 hover:underline"
                  >
                    {source.customRoleName || tx("Custom Role")}
                  </Link>
                ),
              }}
            />
          </span>
        ) : props.mode === "team" ? (
          <span>{tx("Direct permission")}</span>
        ) : (
          <></>
        )}
        {renderScopeAndLabels(source.scope, source.labels)}
      </span>
    );
  };

  const trimmedSearch: string = searchQuery.trim().toLowerCase();

  const visibleProducts: Array<ResolvedProductAccess> = useMemo(() => {
    const base: Array<ResolvedProductAccess> =
      showAllProducts || trimmedSearch.length > 0
        ? summary.productAccess
        : summary.productAccess.filter(
            (item: ResolvedProductAccess): boolean => {
              return (
                item.effectiveLevel !== null ||
                item.directGrants.length > 0 ||
                item.hasActiveBlock
              );
            },
          );

    if (!trimmedSearch) {
      return base;
    }

    return base.filter((item: ResolvedProductAccess): boolean => {
      const titleText: string = tx(item.product.title);
      const sourceText: string = [...item.directGrants, ...item.inheritedGrants]
        .map((grant: ResolvedProductGrant): string => {
          return `${grant.permissionTitle} ${grant.source.teamName} ${grant.source.customRoleName || ""}`;
        })
        .join(" ");
      const blockText: string = item.blocks
        .map((block: ResolvedBlockEntry): string => {
          return `${block.title} ${block.teamName}`;
        })
        .join(" ");

      return [
        item.product.key,
        item.product.title,
        titleText,
        item.effectiveLevel || "",
        sourceText,
        blockText,
      ]
        .join(" ")
        .toLowerCase()
        .includes(trimmedSearch);
    });
  }, [summary.productAccess, showAllProducts, trimmedSearch]);

  if (props.error) {
    return (
      <Card title="Effective Permissions">
        <ErrorMessage message={props.error} onRefreshClick={props.onRefresh} />
      </Card>
    );
  }

  if (props.isLoading) {
    return (
      <Card
        title="Effective Permissions"
        description={
          props.mode === "user"
            ? "Resolved access across all teams, custom roles, label scopes, and active blocks."
            : "Resolved access for this team across direct permissions, custom roles, scopes, and active blocks."
        }
      >
        <DetailListSkeleton fields={6} />
      </Card>
    );
  }

  return (
    <div className="space-y-6" data-testid={EFFECTIVE_PERMISSIONS_TEST_ID}>
      {/* Overview & Sources Card */}
      <Card
        title="Effective Permissions"
        description={
          props.mode === "user"
            ? "Resolved access across all teams, custom roles, label scopes, and active blocks."
            : "Resolved access for this team across direct permissions, custom roles, scopes, and active blocks."
        }
      >
        <div className="space-y-5">
          {/* Summary counts */}
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            <div className="rounded-lg border border-gray-200 p-3">
              <div className="text-xs font-medium text-gray-500">
                {tx("Products with Access")}
              </div>
              <div
                className="mt-1 text-lg font-semibold text-gray-900"
                data-testid="effective-permissions-products-count"
              >
                {summary.counts.activeProducts}
              </div>
            </div>
            <div className="rounded-lg border border-gray-200 p-3">
              <div className="text-xs font-medium text-gray-500">
                {tx("Project-Wide Roles")}
              </div>
              <div
                className="mt-1 text-lg font-semibold text-gray-900"
                data-testid="effective-permissions-whole-project-count"
              >
                {summary.counts.wholeProjectRoles}
              </div>
            </div>
            <div className="rounded-lg border border-gray-200 p-3">
              <div className="text-xs font-medium text-gray-500">
                {tx("Granular Permissions")}
              </div>
              <div
                className="mt-1 text-lg font-semibold text-gray-900"
                data-testid="effective-permissions-granular-count"
              >
                {summary.counts.granularPermissions}
              </div>
            </div>
            <div className="rounded-lg border border-gray-200 p-3">
              <div className="text-xs font-medium text-gray-500">
                {tx("Active Blocks")}
              </div>
              <div
                className={`mt-1 text-lg font-semibold ${
                  summary.counts.activeBlocks > 0
                    ? "text-red-700"
                    : "text-gray-900"
                }`}
                data-testid="effective-permissions-blocks-count"
              >
                {summary.counts.activeBlocks}
              </div>
            </div>
          </div>

          {/* Teams (for user mode) */}
          {props.mode === "user" && (
            <div className="space-y-2">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                {tx("Inherited Teams")}
              </h3>
              {summary.activeTeams.length === 0 ? (
                <p className="text-sm text-gray-500">
                  {tx("This user is not an active member of any team yet.")}
                </p>
              ) : (
                <div className="flex flex-wrap gap-2">
                  {summary.activeTeams.map(
                    (team: EffectiveTeamMembership): ReactElement => {
                      const teamRoute: Route = RouteUtil.populateRouteParams(
                        RouteMap[PageMap.TEAM_VIEW_PERMISSIONS] as Route,
                        { modelId: new ObjectID(team.teamId) },
                      );

                      return (
                        <Link
                          key={team.teamId}
                          to={teamRoute}
                          className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-gray-50 px-2.5 py-1 text-sm font-medium text-gray-800 hover:bg-gray-100"
                        >
                          <Icon
                            icon={IconProp.Team}
                            className="h-3.5 w-3.5 text-gray-500"
                          />
                          <span>{team.teamName}</span>
                        </Link>
                      );
                    },
                  )}
                </div>
              )}

              {summary.pendingTeams.length > 0 && (
                <p
                  className="text-xs text-amber-700"
                  data-testid="effective-permissions-pending-teams"
                >
                  {tx("Pending invitations (no access granted yet):")}{" "}
                  {summary.pendingTeams
                    .map((team: EffectiveTeamMembership): string => {
                      return team.teamName;
                    })
                    .join(", ")}
                </p>
              )}
            </div>
          )}

          {/* Inherited Custom Roles */}
          {summary.inheritedCustomRoles.length > 0 && (
            <div className="space-y-2">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                {tx("Custom Roles")}
              </h3>
              <div className="flex flex-wrap gap-2">
                {summary.inheritedCustomRoles.map(
                  (role: InheritedCustomRoleRef): ReactElement => {
                    const roleRoute: Route = RouteUtil.populateRouteParams(
                      RouteMap[PageMap.TEAM_ROLE_VIEW] as Route,
                      { modelId: new ObjectID(role.customRoleId) },
                    );

                    return (
                      <Link
                        key={`${role.teamId}-${role.customRoleId}`}
                        to={roleRoute}
                        className="inline-flex items-center gap-1.5 rounded-md border border-indigo-200 bg-indigo-50 px-2.5 py-1 text-sm font-medium text-indigo-800 hover:bg-indigo-100"
                      >
                        <Icon
                          icon={IconProp.ShieldCheck}
                          className="h-3.5 w-3.5 text-indigo-600"
                        />
                        <span>{role.customRoleName}</span>
                        {props.mode === "user" && (
                          <span className="text-xs text-indigo-600">
                            ({role.teamName})
                          </span>
                        )}
                      </Link>
                    );
                  },
                )}
              </div>
            </div>
          )}

          {/* Whole-Project Roles */}
          <div className="space-y-2">
            <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
              {tx("Project-Wide Roles")}
            </h3>
            {summary.wholeProjectRoles.length === 0 ? (
              <TableEmptyValue />
            ) : (
              <ul
                className="divide-y divide-gray-200 rounded-lg border border-gray-200"
                data-testid="effective-permissions-whole-project-list"
              >
                {summary.wholeProjectRoles.map(
                  (role: ResolvedWholeProjectRole): ReactElement => {
                    return (
                      <li
                        key={role.permission}
                        className="flex flex-col gap-1.5 px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between"
                      >
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-sm font-medium text-gray-900">
                            {tx(role.title)}
                          </span>
                          {role.isFullyBlocked ? (
                            <Pill text="Blocked" tone={PillTone.Danger} />
                          ) : (
                            <Pill text="Active" tone={PillTone.Success} />
                          )}
                        </div>
                        <div className="flex flex-col gap-1 sm:items-end">
                          {role.sources.map(
                            (
                              source: PermissionSourceRef,
                              idx: number,
                            ): ReactElement => {
                              return (
                                <div key={`${source.teamId}-${idx}`}>
                                  {renderSourceLine(source)}
                                </div>
                              );
                            },
                          )}
                          {role.blockedBy.map(
                            (block: ResolvedBlockEntry): ReactElement => {
                              return (
                                <div
                                  key={block.id}
                                  className="inline-flex flex-wrap items-center gap-1.5 text-xs font-medium text-red-700"
                                >
                                  <span>
                                    {translator.translateTemplate(
                                      "Blocked by team {{team}}",
                                      { team: block.teamName },
                                    )}
                                  </span>
                                  {renderScopeAndLabels(
                                    block.scope,
                                    block.labels,
                                  )}
                                </div>
                              );
                            },
                          )}
                        </div>
                      </li>
                    );
                  },
                )}
              </ul>
            )}
          </div>
        </div>
      </Card>

      {/* Active Blocks Card (shown prominently whenever any block applies) */}
      {summary.activeBlocks.length > 0 && (
        <Card
          title="Active Block Permissions"
          description="Block permissions always override allow grants from any team or custom role."
        >
          <ul
            className="divide-y divide-red-100 rounded-lg border border-red-200 bg-red-50/40"
            data-testid="effective-permissions-blocks-list"
          >
            {summary.activeBlocks.map(
              (block: ResolvedBlockEntry): ReactElement => {
                const teamRoute: Route = RouteUtil.populateRouteParams(
                  RouteMap[PageMap.TEAM_VIEW_PERMISSIONS] as Route,
                  { modelId: new ObjectID(block.teamId) },
                );

                return (
                  <li
                    key={block.id}
                    className="flex flex-col gap-1.5 px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between"
                    data-testid={`effective-block-${block.permission}`}
                  >
                    <div className="flex items-start gap-2.5">
                      <Icon
                        icon={IconProp.Lock}
                        className="mt-0.5 h-4 w-4 flex-none text-red-600"
                      />
                      <div>
                        <div className="text-sm font-medium text-gray-900">
                          {tx(block.title)}
                        </div>
                        <div className="text-xs text-red-700">
                          <TranslatedSentence
                            template={translationKey(
                              "Blocked by team {{team}}",
                            )}
                            slots={{
                              team: (
                                <Link
                                  to={teamRoute}
                                  className="font-semibold underline"
                                >
                                  {block.teamName}
                                </Link>
                              ),
                            }}
                          />
                        </div>
                      </div>
                    </div>
                    <div>{renderScopeAndLabels(block.scope, block.labels)}</div>
                  </li>
                );
              },
            )}
          </ul>
        </Card>
      )}

      {/* Resolved Product Access Card */}
      <Card
        title="Resolved Product Access"
        description="Effective access level for every product after combining direct grants, inherited whole-project roles, scopes, and blocks."
        buttons={[
          {
            title: showAllProducts
              ? "Show Active Products Only"
              : "Show All Products",
            icon: showAllProducts ? IconProp.ChevronUp : IconProp.ChevronDown,
            buttonStyle: ButtonStyleType.OUTLINE,
            onClick: () => {
              setShowAllProducts(!showAllProducts);
            },
          },
        ]}
      >
        <div className="space-y-4">
          <div className="max-w-sm">
            <Input
              placeholder="Filter products or teams..."
              isSearchOrFilter={true}
              value={searchQuery}
              onChange={(value: string): void => {
                setSearchQuery(value);
              }}
              dataTestId="effective-permissions-search"
            />
          </div>

          {visibleProducts.length === 0 ? (
            <p className="py-4 text-sm text-gray-500">
              {trimmedSearch
                ? tx("No products match your filter.")
                : tx("No product-level permissions are granted yet.")}
            </p>
          ) : (
            <ul
              className="divide-y divide-gray-200 rounded-lg border border-gray-200"
              data-testid="effective-permissions-products-list"
            >
              {visibleProducts.map(
                (item: ResolvedProductAccess): ReactElement => {
                  return (
                    <li
                      key={item.product.key}
                      className="flex flex-col gap-2 px-3 py-2.5 sm:flex-row sm:items-start sm:justify-between"
                      data-testid={`effective-product-${item.product.key}`}
                    >
                      <div className="flex min-w-0 items-start gap-3">
                        <div className="flex h-8 w-8 flex-none items-center justify-center rounded-md bg-gray-100">
                          <Icon
                            icon={item.product.icon}
                            className="h-4 w-4 text-gray-600"
                          />
                        </div>
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-sm font-medium text-gray-900">
                              {tx(item.product.title)}
                            </span>
                            <Pill
                              text={getLevelDisplayText(item.effectiveLevel)}
                              tone={getLevelTone(item.effectiveLevel)}
                            />
                            {item.hasActiveBlock && (
                              <Pill text="Has block" tone={PillTone.Danger} />
                            )}
                          </div>

                          <div className="mt-1 space-y-1">
                            {item.directGrants.map(
                              (
                                grant: ResolvedProductGrant,
                                idx: number,
                              ): ReactElement => {
                                return (
                                  <div
                                    key={`direct-${grant.permission}-${idx}`}
                                    className="flex flex-wrap items-center gap-1.5 text-xs text-gray-600"
                                  >
                                    <span className="font-medium text-gray-800">
                                      {tx(grant.permissionTitle)}
                                    </span>
                                    {renderSourceLine(grant.source)}
                                  </div>
                                );
                              },
                            )}
                            {item.inheritedGrants.map(
                              (
                                grant: ResolvedProductGrant,
                                idx: number,
                              ): ReactElement => {
                                return (
                                  <div
                                    key={`inherited-${grant.permission}-${idx}`}
                                    className="flex flex-wrap items-center gap-1.5 text-xs text-gray-500"
                                  >
                                    <span>
                                      {tx("Inherited from")}{" "}
                                      <span className="font-medium text-gray-700">
                                        {tx(grant.permissionTitle)}
                                      </span>
                                    </span>
                                    {renderSourceLine(grant.source)}
                                  </div>
                                );
                              },
                            )}
                            {item.blocks.map(
                              (block: ResolvedBlockEntry): ReactElement => {
                                return (
                                  <div
                                    key={`block-${block.id}`}
                                    className="flex flex-wrap items-center gap-1.5 text-xs font-medium text-red-700"
                                  >
                                    <span>
                                      {translator.translateTemplate(
                                        "{{permission}} blocked by team {{team}}",
                                        {
                                          permission: tx(block.title),
                                          team: block.teamName,
                                        },
                                      )}
                                    </span>
                                    {renderScopeAndLabels(
                                      block.scope,
                                      block.labels,
                                    )}
                                  </div>
                                );
                              },
                            )}
                          </div>
                        </div>
                      </div>
                    </li>
                  );
                },
              )}
            </ul>
          )}
        </div>
      </Card>

      {/* Granular Permissions Card */}
      {summary.granularPermissions.length > 0 && (
        <Card
          title="Granular Permissions"
          description="Individual permissions granted directly or through a custom role, alongside any blocking teams."
        >
          <ul
            className="divide-y divide-gray-200 rounded-lg border border-gray-200"
            data-testid="effective-permissions-granular-list"
          >
            {summary.granularPermissions.map(
              (item: ResolvedGranularPermission): ReactElement => {
                return (
                  <li
                    key={item.permission}
                    className="flex flex-col gap-1.5 px-3 py-2.5 sm:flex-row sm:items-start sm:justify-between"
                  >
                    <div>
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-medium text-gray-900">
                          {tx(item.title)}
                        </span>
                        {item.group && (
                          <Pill text={item.group} tone={PillTone.Neutral} />
                        )}
                        {item.isFullyBlocked && (
                          <Pill text="Blocked" tone={PillTone.Danger} />
                        )}
                      </div>
                      <div className="mt-1 space-y-1">
                        {item.sources.map(
                          (
                            source: PermissionSourceRef,
                            idx: number,
                          ): ReactElement => {
                            return (
                              <div key={`${source.teamId}-${idx}`}>
                                {renderSourceLine(source)}
                              </div>
                            );
                          },
                        )}
                        {item.blocks.map(
                          (block: ResolvedBlockEntry): ReactElement => {
                            return (
                              <div
                                key={block.id}
                                className="flex flex-wrap items-center gap-1.5 text-xs font-medium text-red-700"
                              >
                                <span>
                                  {translator.translateTemplate(
                                    "Blocked by team {{team}}",
                                    { team: block.teamName },
                                  )}
                                </span>
                                {renderScopeAndLabels(
                                  block.scope,
                                  block.labels,
                                )}
                              </div>
                            );
                          },
                        )}
                      </div>
                    </div>
                  </li>
                );
              },
            )}
          </ul>
        </Card>
      )}
    </div>
  );
};

export default EffectivePermissionsInspector;
