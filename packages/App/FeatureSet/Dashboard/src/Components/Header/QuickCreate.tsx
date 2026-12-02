import {
  computeCreateActionGates,
  isRoutePathNavigable,
  PaletteCreateActionGates,
} from "../CommandPalette/DashboardCommandPaletteHelpers";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  getOffProductOfPath,
  getProductsOfPath,
} from "../../Utils/ProjectProducts/ProductOfRoute";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import Project from "Common/Models/DatabaseModels/Project";
import Route from "Common/Types/API/Route";
import { CREATE_FORM_QUERY_STRING } from "Common/Types/CreateFormAddress";
import { HeldPermissions } from "Common/Types/HeldPermissions";
import IconProp from "Common/Types/Icon/IconProp";
import ProductKey from "Common/Types/Product/ProductKey";
import { ServerProductsOff } from "Common/Types/Product/ServerProducts";
import HeaderIconDropdownButton from "Common/UI/Components/Header/HeaderIconDropdownButton";
import IconDropdownItem from "Common/UI/Components/Header/IconDropdown/IconDropdownItem";
import IconDropdownMenu from "Common/UI/Components/Header/IconDropdown/IconDropdownMenu";
import IconDropdownRow from "Common/UI/Components/Header/IconDropdown/IconDropdownRow";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import User from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { useTranslation } from "react-i18next";

export interface HeaderQuickCreateAction {
  id: string;
  title: string;
  icon: IconProp;
  pageMap: PageMap;
  queryString?: string | undefined;
}

interface QuickCreateActionDefinition extends HeaderQuickCreateAction {
  isAllowed: (gates: PaletteCreateActionGates) => boolean;
}

const HEADER_QUICK_CREATE_ACTIONS: ReadonlyArray<QuickCreateActionDefinition> =
  [
    {
      id: "declare-incident",
      title: translationKey("Declare Incident"),
      icon: IconProp.Alert,
      pageMap: PageMap.INCIDENT_CREATE,
      isAllowed: (gates: PaletteCreateActionGates): boolean => {
        return Boolean(gates.canCreateIncident);
      },
    },
    {
      id: "create-monitor",
      title: translationKey("Create Monitor"),
      icon: IconProp.AltGlobe,
      pageMap: PageMap.MONITOR_CREATE,
      isAllowed: (gates: PaletteCreateActionGates): boolean => {
        return Boolean(gates.canCreateMonitor);
      },
    },
    {
      id: "create-status-page",
      title: translationKey("Create Status Page"),
      icon: IconProp.CheckCircle,
      pageMap: PageMap.STATUS_PAGES,
      queryString: CREATE_FORM_QUERY_STRING,
      isAllowed: (gates: PaletteCreateActionGates): boolean => {
        return Boolean(gates.canCreateStatusPage);
      },
    },
    {
      id: "schedule-maintenance",
      title: translationKey("Schedule Maintenance"),
      icon: IconProp.Clock,
      pageMap: PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE,
      isAllowed: (gates: PaletteCreateActionGates): boolean => {
        return Boolean(gates.canCreateScheduledMaintenance);
      },
    },
    {
      id: "invite-team-member",
      title: translationKey("Invite Team Member"),
      icon: IconProp.UserPlus,
      pageMap: PageMap.USERS,
      queryString: CREATE_FORM_QUERY_STRING,
      isAllowed: (gates: PaletteCreateActionGates): boolean => {
        return Boolean(gates.canInviteUser);
      },
    },
  ];

const isActionProductOff: (
  definition: QuickCreateActionDefinition,
  offOnServer: ServerProductsOff,
) => boolean = (
  definition: QuickCreateActionDefinition,
  offOnServer: ServerProductsOff,
): boolean => {
  const route: Route | undefined = RouteMap[definition.pageMap];

  return Boolean(
    route &&
      getOffProductOfPath({
        pathname: route.toString(),
        offOnServer: offOnServer,
      }),
  );
};

const isActionProductHidden: (
  definition: QuickCreateActionDefinition,
  hiddenProducts: ReadonlyArray<ProductKey>,
) => boolean = (
  definition: QuickCreateActionDefinition,
  hiddenProducts: ReadonlyArray<ProductKey>,
): boolean => {
  if (hiddenProducts.length === 0) {
    return false;
  }

  const route: Route | undefined = RouteMap[definition.pageMap];

  if (!route) {
    return false;
  }

  return getProductsOfPath(route.toString()).some(
    (product: ProductKey): boolean => {
      return hiddenProducts.includes(product);
    },
  );
};

export const getHeaderQuickCreateActions: (
  gates: PaletteCreateActionGates,
  offOnServer?: ServerProductsOff,
  hiddenProducts?: ReadonlyArray<ProductKey>,
) => Array<HeaderQuickCreateAction> = (
  gates: PaletteCreateActionGates,
  offOnServer: ServerProductsOff = {},
  hiddenProducts: ReadonlyArray<ProductKey> = [],
): Array<HeaderQuickCreateAction> => {
  return HEADER_QUICK_CREATE_ACTIONS.filter(
    (definition: QuickCreateActionDefinition): boolean => {
      return (
        definition.isAllowed(gates) &&
        !isActionProductOff(definition, offOnServer) &&
        !isActionProductHidden(definition, hiddenProducts)
      );
    },
  ).map((definition: QuickCreateActionDefinition): HeaderQuickCreateAction => {
    return {
      id: definition.id,
      title: definition.title,
      icon: definition.icon,
      pageMap: definition.pageMap,
      queryString: definition.queryString,
    };
  });
};

export const getSafeHeaderCreateActionGates: () => PaletteCreateActionGates =
  (): PaletteCreateActionGates => {
    let isMasterAdmin: boolean = false;

    try {
      isMasterAdmin =
        typeof User.isMasterAdmin === "function"
          ? Boolean(User.isMasterAdmin())
          : false;
    } catch {
      isMasterAdmin = false;
    }

    try {
      const held: HeldPermissions | null =
        typeof PermissionGate.getHeldPermissions === "function"
          ? PermissionGate.getHeldPermissions()
          : null;

      return computeCreateActionGates({
        held: held,
        isMasterAdmin: isMasterAdmin,
      });
    } catch {
      return computeCreateActionGates({
        held: null,
        isMasterAdmin: isMasterAdmin,
      });
    }
  };

export interface ComponentProps {
  selectedProject: Project | null;
  wrapperClassName?: string | undefined;
  gates?: PaletteCreateActionGates | undefined;
}

const QuickCreate: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();
  const [isDropdownVisible, setIsDropdownVisible] = useState<boolean>(false);
  const products: ProjectProductsState = useProjectProducts();

  const projectId: string | undefined = props.selectedProject?.id?.toString();

  if (!projectId) {
    return <></>;
  }

  const gates: PaletteCreateActionGates =
    props.gates || getSafeHeaderCreateActionGates();

  const actions: Array<HeaderQuickCreateAction> = getHeaderQuickCreateActions(
    gates,
    products.answer.offOnServer || {},
    products.answer.hidden || [],
  );

  if (actions.length === 0) {
    return <></>;
  }

  const resolveActionRoute: (
    action: HeaderQuickCreateAction,
  ) => Route | undefined = (
    action: HeaderQuickCreateAction,
  ): Route | undefined => {
    const rawRoute: Route | undefined = RouteMap[action.pageMap];

    if (!rawRoute) {
      return undefined;
    }

    let path: string = RouteUtil.populateRouteParams(rawRoute).toString();

    if (path.includes(":projectId")) {
      path = path.replace(":projectId", projectId);
    }

    if (!isRoutePathNavigable(path)) {
      return undefined;
    }

    return new Route(
      action.queryString ? `${path}${action.queryString}` : path,
    );
  };

  const button: ReactElement = (
    <HeaderIconDropdownButton
      icon={IconProp.Add}
      name={t("header.quickCreate", "Quick Create")}
      showDropdown={isDropdownVisible}
      onClick={() => {
        setIsDropdownVisible(true);
      }}
    >
      <IconDropdownMenu>
        <IconDropdownRow dataTestId="header-quick-create-menu">
          {actions.map((action: HeaderQuickCreateAction): ReactElement => {
            const targetRoute: Route | undefined = resolveActionRoute(action);

            return (
              <IconDropdownItem
                key={action.id}
                title={translator.translateText(action.title) || action.title}
                icon={action.icon}
                {...(targetRoute ? { url: targetRoute } : {})}
                onClick={() => {
                  setIsDropdownVisible(false);
                }}
              />
            );
          })}
        </IconDropdownRow>
      </IconDropdownMenu>
    </HeaderIconDropdownButton>
  );

  if (props.wrapperClassName) {
    return <div className={props.wrapperClassName}>{button}</div>;
  }

  return button;
};

export default QuickCreate;
