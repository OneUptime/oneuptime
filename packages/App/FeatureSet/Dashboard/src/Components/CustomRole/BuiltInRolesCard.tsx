import { getRoleCardSelectOptions } from "../Permission/RoleCardSelectOptions";
import {
  UNIFIED_PRODUCTS,
  UnifiedProductDefinition,
} from "../Permission/UnifiedProductAccess";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import Permission from "Common/Types/Permission";
import PermissionDescriptions, {
  DescribedPermissionProps,
} from "Common/Types/PermissionDescriptions";
import {
  isProductLevelPermission,
  ProductLevel,
} from "Common/Types/Product/ProductLevels";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import {
  CardSelectOption,
  CardSelectOptionGroup,
} from "Common/UI/Components/CardSelect/CardSelect";
import Icon from "Common/UI/Components/Icon/Icon";
import Input from "Common/UI/Components/Input/Input";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";

/*
 * THE ROLES EVERY PROJECT HAS, READ-ONLY, under the project's custom roles
 * on the Roles page: all 118 built-in roles — the 4 whole-project roles and
 * 36 area roles (RoleCardSelectOptions, RoleCatalog) plus all 78 per-product
 * level roles (ProductLevels, UnifiedProductAccess) — so the count and list
 * match the unified Product Access Matrix completely (#11685).
 */

export const BUILT_IN_ROLES_CARD_TEST_ID: string = "built-in-roles";
export const BUILT_IN_ROLES_LIST_TEST_ID: string = "built-in-roles-list";

const LEVELS_HIGHEST_FIRST: ReadonlyArray<ProductLevel> = [
  ProductLevel.Admin,
  ProductLevel.Member,
  ProductLevel.Viewer,
];

const getProductLevelRoleGroups: () => Array<CardSelectOptionGroup> =
  (): Array<CardSelectOptionGroup> => {
    const propsByPermission: Dictionary<DescribedPermissionProps> =
      PermissionDescriptions.getAllPermissionPropsAsDictionary();
    const productGroups: Array<CardSelectOptionGroup> = [];

    for (const product of UNIFIED_PRODUCTS as ReadonlyArray<UnifiedProductDefinition>) {
      const options: Array<CardSelectOption> = [];

      for (const level of LEVELS_HIGHEST_FIRST) {
        const permission: Permission | undefined = product.permissions[level];

        if (!permission || !isProductLevelPermission(permission)) {
          continue;
        }

        const permProps: DescribedPermissionProps | undefined =
          propsByPermission[permission];

        options.push({
          value: permission,
          title: permProps?.title || permission,
          description:
            permProps?.description || product.levelDescriptions[level] || "",
          icon: product.icon,
        });
      }

      if (options.length > 0) {
        productGroups.push({
          label: product.title,
          options: options,
        });
      }
    }

    return productGroups;
  };

const BuiltInRolesCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(false);
  const [searchQuery, setSearchQuery] = useState<string>("");

  // What each role can do in full: this card is for looking all 118 built-in roles up.
  const groups: Array<CardSelectOptionGroup> = useMemo(() => {
    return [
      ...getRoleCardSelectOptions({ fullDescriptions: true }),
      ...getProductLevelRoleGroups(),
    ];
  }, []);

  const roleCount: number = groups.reduce(
    (count: number, group: CardSelectOptionGroup): number => {
      return count + group.options.length;
    },
    0,
  );

  const trimmedSearch: string = searchQuery.trim().toLowerCase();

  const visibleGroups: Array<CardSelectOptionGroup> = useMemo(() => {
    if (!trimmedSearch) {
      return groups;
    }

    return groups
      .map((group: CardSelectOptionGroup): CardSelectOptionGroup => {
        const groupLabel: string =
          translator.translateText(group.label) || group.label;

        const matchingOptions: Array<CardSelectOption> = group.options.filter(
          (option: CardSelectOption): boolean => {
            const titleText: string =
              translator.translateText(option.title) || option.title;
            const descText: string = option.description
              ? translator.translateText(option.description) ||
                option.description
              : "";

            const haystack: string = [
              group.label,
              groupLabel,
              option.title,
              titleText,
              option.description || "",
              descText,
            ]
              .join(" ")
              .toLowerCase();

            return haystack.includes(trimmedSearch);
          },
        );

        return {
          label: group.label,
          options: matchingOptions,
        };
      })
      .filter((group: CardSelectOptionGroup): boolean => {
        return group.options.length > 0;
      });
  }, [groups, trimmedSearch, translator]);

  return (
    <div data-testid={BUILT_IN_ROLES_CARD_TEST_ID}>
      <Card
        title="Built-in Roles"
        description={translator.translatePlural(
          {
            one: "Every project has this {{count}} role. It can't be changed: give it to a team on the team's Permissions page, or bundle it into a custom role.",
            other:
              "Every project has these {{count}} roles. They can't be changed: give one to a team on the team's Permissions page, or bundle several into a custom role.",
          },
          roleCount,
        )}
        buttons={[
          {
            title: isOpen ? "Hide Built-in Roles" : "Show Built-in Roles",
            icon: isOpen ? IconProp.ChevronUp : IconProp.ChevronDown,
            buttonStyle: ButtonStyleType.OUTLINE,
            onClick: () => {
              setIsOpen(!isOpen);
            },
          },
        ]}
      >
        {isOpen ? (
          <div className="space-y-6" data-testid={BUILT_IN_ROLES_LIST_TEST_ID}>
            <div className="max-w-sm">
              <Input
                placeholder="Filter built-in roles..."
                isSearchOrFilter={true}
                value={searchQuery}
                onChange={(value: string): void => {
                  setSearchQuery(value);
                }}
                dataTestId="built-in-roles-search"
              />
            </div>

            {visibleGroups.length === 0 ? (
              <p className="py-2 text-sm text-gray-500">
                {translator.translateText(
                  "No built-in roles match your filter.",
                )}
              </p>
            ) : (
              visibleGroups.map(
                (group: CardSelectOptionGroup): ReactElement => {
                  return (
                    <section key={group.label}>
                      <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                        {translator.translateText(group.label)}
                      </h3>
                      <ul className="mt-2 divide-y divide-gray-200 rounded-lg border border-gray-200">
                        {group.options.map(
                          (option: CardSelectOption): ReactElement => {
                            return (
                              <li
                                key={String(option.value)}
                                className="flex min-w-0 items-start gap-3 px-3 py-2.5"
                              >
                                {option.icon ? (
                                  <div className="flex h-8 w-8 flex-none items-center justify-center rounded-md bg-gray-100">
                                    <Icon
                                      icon={option.icon}
                                      className="h-4 w-4 text-gray-600"
                                    />
                                  </div>
                                ) : (
                                  <></>
                                )}
                                <div className="flex min-w-0 flex-1 flex-col gap-0.5 lg:flex-row lg:gap-4">
                                  <div className="break-words pt-1.5 text-sm font-medium text-gray-900 lg:w-56 lg:flex-none">
                                    {translator.translateText(option.title)}
                                  </div>
                                  {option.description ? (
                                    <div className="min-w-0 break-words text-sm text-gray-500 lg:pt-1.5">
                                      {translator.translateText(
                                        option.description,
                                      )}
                                    </div>
                                  ) : (
                                    <></>
                                  )}
                                </div>
                              </li>
                            );
                          },
                        )}
                      </ul>
                    </section>
                  );
                },
              )
            )}
          </div>
        ) : (
          <></>
        )}
      </Card>
    </div>
  );
};

export default BuiltInRolesCard;
