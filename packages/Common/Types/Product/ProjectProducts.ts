import ProductKey, { PRODUCT_KEYS, parseProductKeys } from "./ProductKey";
import { ProductUsage } from "./ProductUsage";
import ProjectGoal from "../WelcomeChecklist/ProjectGoal";
import { JSONObject } from "../JSON";

/*
 * THE PRODUCTS A PROJECT SHOWS (#6814).
 *
 * OneUptime has 47 products, and a team that watches ten websites and runs a
 * status page uses four of them. A project can hide the ones it does not
 * use (Project Settings > Products), so its menu, Home and Search's list
 * show what it uses.
 *
 * Only a member hides a product. Every product is shown until someone who
 * may edit the project hides it on Project Settings > Products. Nothing
 * hides one by itself: not the project's goals (what it came to do, as
 * answered on Home), not a product that is not set up yet, not one nobody
 * has opened.
 *
 * Hidden is not off. A hidden product is left out of the products menu's
 * categories, the Recently visited row, Home's Explore and Your project
 * card, Search's list while browsing and the keyboard shortcuts list. It is
 * still under More products at the foot of the menu, Search still finds it,
 * its pages, addresses and API keep working, and its data keeps arriving.
 * A product a person pinned stays pinned (ProductPins.ts): the menu is the
 * same for every member, and a pin is that person's own.
 *
 * The list is kept on the project, in Project.productSettings, as this
 * file's ProjectProductSettings. Read it with parseProjectProductSettings,
 * never as it is stored:
 *
 *   null     nothing chosen: every product is shown.
 *   {...}    the products a member hid on Project Settings > Products.
 *
 * Choosing a project's goals used to hide every product they did not name,
 * in a list marked "goals" (LEGACY_GOALS_CHOSEN_BY). Nobody chose that
 * list, so it reads as nothing chosen: every product is shown again, and a
 * member's first change starts from every product shown.
 *
 * A server can switch products off for every project (#6815). That is a
 * layer on top of this one, stronger than the project's choice and than a
 * person's pins: see getProductPlacement.
 *
 * Pure: the server, the Dashboard and their tests read it.
 */

/*
 * The project's own settings, which can never be hidden: hiding Project
 * Settings would hide the page that shows it again.
 */
export const ALWAYS_SHOWN_PRODUCTS: ReadonlyArray<ProductKey> = [
  ProductKey.Users,
  ProductKey.Teams,
  ProductKey.ProjectSettings,
];

export const isHideableProduct: (product: ProductKey) => boolean = (
  product: ProductKey,
): boolean => {
  return !ALWAYS_SHOWN_PRODUCTS.includes(product);
};

// Every product a project may hide, in the menu's order.
export const HIDEABLE_PRODUCTS: ReadonlyArray<ProductKey> =
  PRODUCT_KEYS.filter(isHideableProduct);

/*
 * Essentials: the seven core products a problem flows through (Monitors,
 * Incidents, Alerts, On-Call, Status Pages, Scheduled Maintenance, SLOs).
 * Kept visible by default when focusing a project from its goals or when
 * hiding unused products, because having zero incidents or maintenance
 * windows is healthy, not unused.
 */
export const ESSENTIAL_PRODUCTS: ReadonlyArray<ProductKey> = [
  ProductKey.Monitors,
  ProductKey.Incidents,
  ProductKey.Alerts,
  ProductKey.OnCall,
  ProductKey.StatusPages,
  ProductKey.ScheduledMaintenance,
  ProductKey.Slos,
];

/*
 * One-click workspace presets on Project Settings > Products (#11666):
 * teams pick the slice of OneUptime they use daily, while every other
 * product stays one click away under More products and Search.
 */
export enum ProjectProductsPreset {
  UptimeAndStatusPages = "uptime-and-status-pages",
  IncidentAndOnCall = "incident-and-on-call",
  FullStackObservability = "full-stack-observability",
  InfrastructureAndCloud = "infrastructure-and-cloud",
  SecurityAndData = "security-and-data",
  Everything = "everything",
}

export const PROJECT_PRODUCTS_PRESETS: ReadonlyArray<ProjectProductsPreset> = [
  ProjectProductsPreset.UptimeAndStatusPages,
  ProjectProductsPreset.IncidentAndOnCall,
  ProjectProductsPreset.FullStackObservability,
  ProjectProductsPreset.InfrastructureAndCloud,
  ProjectProductsPreset.SecurityAndData,
  ProjectProductsPreset.Everything,
];

export const PROJECT_PRODUCTS_OF_PRESET: Readonly<
  Record<ProjectProductsPreset, ReadonlyArray<ProductKey>>
> = {
  [ProjectProductsPreset.UptimeAndStatusPages]: [
    ProductKey.Monitors,
    ProductKey.Incidents,
    ProductKey.OnCall,
    ProductKey.StatusPages,
    ProductKey.ScheduledMaintenance,
  ],
  [ProjectProductsPreset.IncidentAndOnCall]: [
    ProductKey.Monitors,
    ProductKey.Incidents,
    ProductKey.Alerts,
    ProductKey.OnCall,
    ProductKey.StatusPages,
    ProductKey.ScheduledMaintenance,
    ProductKey.Slos,
    ProductKey.Workflows,
    ProductKey.Runbooks,
    ProductKey.Forms,
  ],
  [ProjectProductsPreset.FullStackObservability]: [
    ProductKey.Monitors,
    ProductKey.Incidents,
    ProductKey.Alerts,
    ProductKey.OnCall,
    ProductKey.StatusPages,
    ProductKey.ScheduledMaintenance,
    ProductKey.Slos,
    ProductKey.Logs,
    ProductKey.Metrics,
    ProductKey.Traces,
    ProductKey.Profiles,
    ProductKey.Exceptions,
    ProductKey.Llm,
    ProductKey.Topology,
    ProductKey.AIChat,
    ProductKey.AIInsights,
    ProductKey.Services,
    ProductKey.Databases,
    ProductKey.Queues,
    ProductKey.Rum,
    ProductKey.Dashboards,
    ProductKey.Workflows,
  ],
  [ProjectProductsPreset.InfrastructureAndCloud]: [
    ProductKey.Monitors,
    ProductKey.Incidents,
    ProductKey.Alerts,
    ProductKey.OnCall,
    ProductKey.StatusPages,
    ProductKey.ScheduledMaintenance,
    ProductKey.Slos,
    ProductKey.Metrics,
    ProductKey.Topology,
    ProductKey.Inventory,
    ProductKey.Hosts,
    ProductKey.Kubernetes,
    ProductKey.Docker,
    ProductKey.DockerSwarm,
    ProductKey.Podman,
    ProductKey.Proxmox,
    ProductKey.OpenStack,
    ProductKey.VMware,
    ProductKey.XcpNg,
    ProductKey.Ceph,
    ProductKey.StorageArrays,
    ProductKey.Network,
    ProductKey.IoT,
    ProductKey.Cloud,
    ProductKey.AppPlatforms,
    ProductKey.Serverless,
    ProductKey.Dashboards,
  ],
  [ProjectProductsPreset.SecurityAndData]: [
    ProductKey.Monitors,
    ProductKey.Incidents,
    ProductKey.Alerts,
    ProductKey.OnCall,
    ProductKey.Logs,
    ProductKey.DataObservability,
    ProductKey.SecurityEvents,
    ProductKey.DataSecurity,
    ProductKey.Inventory,
    ProductKey.Databases,
    ProductKey.Cloud,
    ProductKey.Dashboards,
    ProductKey.Workflows,
    ProductKey.Runbooks,
  ],
  [ProjectProductsPreset.Everything]: HIDEABLE_PRODUCTS,
};

export const PROJECT_PRESET_TITLES: Readonly<
  Record<ProjectProductsPreset, string>
> = {
  [ProjectProductsPreset.UptimeAndStatusPages]: "Uptime & Status Pages",
  [ProjectProductsPreset.IncidentAndOnCall]: "Incident & On-Call",
  [ProjectProductsPreset.FullStackObservability]: "Full-Stack Observability",
  [ProjectProductsPreset.InfrastructureAndCloud]: "Infrastructure & Cloud",
  [ProjectProductsPreset.SecurityAndData]: "Security & Data",
  [ProjectProductsPreset.Everything]: "Everything",
};

export const isProjectProductsPreset: (
  value: unknown,
) => value is ProjectProductsPreset = (
  value: unknown,
): value is ProjectProductsPreset => {
  return (
    typeof value === "string" &&
    (PROJECT_PRODUCTS_PRESETS as ReadonlyArray<string>).includes(value)
  );
};

// The products to hide in order to keep only `shown` visible (menu order).
export const getHiddenFromShown: (
  shown: ReadonlyArray<ProductKey>,
) => Array<ProductKey> = (
  shown: ReadonlyArray<ProductKey>,
): Array<ProductKey> => {
  return HIDEABLE_PRODUCTS.filter((product: ProductKey): boolean => {
    return !shown.includes(product);
  });
};

// The products a workspace preset hides, in the menu's order.
export const getHiddenByProjectProductsPreset: (
  preset: ProjectProductsPreset,
) => Array<ProductKey> = (preset: ProjectProductsPreset): Array<ProductKey> => {
  return getHiddenFromShown(PROJECT_PRODUCTS_OF_PRESET[preset]);
};

/*
 * The workspace preset matching `hidden` among the hideable products that
 * are not switched off on the server, or null for a custom choice. When
 * nothing is hidden, the preset is always Everything.
 */
export const getProjectProductsPresetOf: (data: {
  hidden: ReadonlyArray<ProductKey>;
  offOnServer?: ReadonlyArray<ProductKey> | undefined;
}) => ProjectProductsPreset | null = (data: {
  hidden: ReadonlyArray<ProductKey>;
  offOnServer?: ReadonlyArray<ProductKey> | undefined;
}): ProjectProductsPreset | null => {
  const offSet: Set<ProductKey> = new Set(data.offOnServer || []);
  const available: Array<ProductKey> = HIDEABLE_PRODUCTS.filter(
    (product: ProductKey): boolean => {
      return !offSet.has(product);
    },
  );
  const hiddenSet: Set<ProductKey> = new Set(
    data.hidden.filter((product: ProductKey): boolean => {
      return isHideableProduct(product) && !offSet.has(product);
    }),
  );

  if (hiddenSet.size === 0) {
    return ProjectProductsPreset.Everything;
  }

  for (const preset of PROJECT_PRODUCTS_PRESETS) {
    if (preset === ProjectProductsPreset.Everything) {
      continue;
    }

    const shown: ReadonlyArray<ProductKey> = PROJECT_PRODUCTS_OF_PRESET[preset];
    const presetHidden: Array<ProductKey> = available.filter(
      (product: ProductKey): boolean => {
        return !shown.includes(product);
      },
    );

    if (
      presetHidden.length === hiddenSet.size &&
      presetHidden.every((product: ProductKey): boolean => {
        return hiddenSet.has(product);
      })
    ) {
      return preset;
    }
  }

  return null;
};

/*
 * Additional products kept visible on top of Essentials when a new project's
 * owner opts in to focusing the menu on their chosen goals during onboarding
 * (#11666). Every other product stays one click away under More products and
 * Search.
 */
export const FOCUS_PRODUCTS_OF_GOAL: Readonly<
  Record<ProjectGoal, ReadonlyArray<ProductKey>>
> = {
  [ProjectGoal.Uptime]: [ProductKey.Monitors],
  [ProjectGoal.OnCall]: [
    ProductKey.OnCall,
    ProductKey.Workflows,
    ProductKey.Runbooks,
  ],
  [ProjectGoal.StatusPage]: [ProductKey.StatusPages],
  [ProjectGoal.Telemetry]: [
    ProductKey.Logs,
    ProductKey.Metrics,
    ProductKey.Traces,
    ProductKey.Profiles,
    ProductKey.Exceptions,
    ProductKey.Topology,
    ProductKey.Services,
    ProductKey.Dashboards,
  ],
  [ProjectGoal.Infrastructure]: [
    ProductKey.Hosts,
    ProductKey.Kubernetes,
    ProductKey.Docker,
    ProductKey.Cloud,
    ProductKey.AppPlatforms,
    ProductKey.Serverless,
    ProductKey.Inventory,
    ProductKey.Dashboards,
  ],
  [ProjectGoal.Import]: [],
  [ProjectGoal.Explore]: HIDEABLE_PRODUCTS,
};

/*
 * The products kept visible when focusing a project's menu on `goals`:
 * Essentials plus every product for the chosen goals, in menu order.
 * Picking Explore (or nothing) keeps every product visible.
 */
export const getShownProductsForGoals: (
  goals: ReadonlyArray<ProjectGoal>,
) => Array<ProductKey> = (
  goals: ReadonlyArray<ProjectGoal>,
): Array<ProductKey> => {
  if (goals.length === 0 || goals.includes(ProjectGoal.Explore)) {
    return [...HIDEABLE_PRODUCTS];
  }

  const shown: Set<ProductKey> = new Set<ProductKey>(ESSENTIAL_PRODUCTS);

  for (const goal of goals) {
    for (const product of FOCUS_PRODUCTS_OF_GOAL[goal] || []) {
      if (isHideableProduct(product)) {
        shown.add(product);
      }
    }
  }

  return HIDEABLE_PRODUCTS.filter((product: ProductKey): boolean => {
    return shown.has(product);
  });
};

// The products hidden when focusing a project's menu on `goals`.
export const getHiddenProductsForGoals: (
  goals: ReadonlyArray<ProjectGoal>,
) => Array<ProductKey> = (
  goals: ReadonlyArray<ProjectGoal>,
): Array<ProductKey> => {
  return getHiddenFromShown(getShownProductsForGoals(goals));
};

/*
 * Currently shown non-Essential products that have no data yet, for the
 * one-click "Hide unused products" action on Project Settings > Products.
 * Essentials and in-use products always stay visible; products switched off
 * on the server or with unknown usage (such as Ask AI or unreadable models)
 * are left untouched.
 */
export const getUnusedShownProducts: (data: {
  usage: Readonly<Partial<Record<ProductKey, ProductUsage>>>;
  hidden: ReadonlyArray<ProductKey>;
  offOnServer?: Readonly<Partial<Record<ProductKey, unknown>>> | undefined;
}) => Array<ProductKey> = (data: {
  usage: Readonly<Partial<Record<ProductKey, ProductUsage>>>;
  hidden: ReadonlyArray<ProductKey>;
  offOnServer?: Readonly<Partial<Record<ProductKey, unknown>>> | undefined;
}): Array<ProductKey> => {
  const off: Readonly<Partial<Record<ProductKey, unknown>>> =
    data.offOnServer || {};

  return HIDEABLE_PRODUCTS.filter((product: ProductKey): boolean => {
    if (
      ESSENTIAL_PRODUCTS.includes(product) ||
      data.hidden.includes(product) ||
      Boolean(off[product])
    ) {
      return false;
    }

    const state: ProductUsage | undefined = data.usage[product];

    return state === ProductUsage.NotSetUp || state === ProductUsage.NothingYet;
  });
};

/*
 * Every product not listed in this project: switched off on the whole server
 * OR hidden by a member on Project Settings > Products. Used by Home and the
 * Header Bell so hiding a product removes its tiles, actions and counts
 * consistently across every surface (matching ProjectResources and Explore).
 */
export const getUnlistedProducts: (data: {
  hidden?: ReadonlyArray<ProductKey> | undefined;
  offOnServer?: Readonly<Partial<Record<ProductKey, unknown>>> | undefined;
}) => Array<ProductKey> = (data: {
  hidden?: ReadonlyArray<ProductKey> | undefined;
  offOnServer?: Readonly<Partial<Record<ProductKey, unknown>>> | undefined;
}): Array<ProductKey> => {
  const hidden: ReadonlyArray<ProductKey> = data.hidden || [];
  const off: Readonly<Partial<Record<ProductKey, unknown>>> =
    data.offOnServer || {};

  return PRODUCT_KEYS.filter((product: ProductKey): boolean => {
    return (
      Boolean(off[product]) ||
      (isHideableProduct(product) && hidden.includes(product))
    );
  });
};

export enum ProjectProductsChosenBy {
  // Changed by a member on Project Settings > Products: the only source.
  Member = "member",
}

/*
 * How a list the project's goals set used to be marked (#6814's first
 * version). Still found in projects that chose their goals then, and in
 * answers a browser remembered: read as nothing chosen, since nobody chose
 * it. Never written.
 */
export const LEGACY_GOALS_CHOSEN_BY: string = "goals";

export interface ProjectProductSettings {
  // The products the project hides, in the menu's order.
  hidden: Array<ProductKey>;
  /*
   * Hidden products somebody chose to keep hidden although they have data:
   * hidden on Project Settings > Products while in use, or "Keep hidden" on
   * Home's line. Home does not ask about them again.
   */
  keptHiddenWithData: Array<ProductKey>;
  chosenBy: ProjectProductsChosenBy;
  // When the list last changed, and who changed it (a member's id), if anyone.
  changedAt: string | null;
  changedByUserId: string | null;
}

const toKeptHidden: (
  kept: ReadonlyArray<ProductKey>,
  hidden: ReadonlyArray<ProductKey>,
) => Array<ProductKey> = (
  kept: ReadonlyArray<ProductKey>,
  hidden: ReadonlyArray<ProductKey>,
): Array<ProductKey> => {
  return PRODUCT_KEYS.filter((product: ProductKey): boolean => {
    return kept.includes(product) && hidden.includes(product);
  });
};

/*
 * The project's settings as stored, or null when nothing was chosen (every
 * product shown). Unknown products and products that can never be hidden
 * are left out, so a stored value never hides Project Settings. A list the
 * goals set (LEGACY_GOALS_CHOSEN_BY) is null too: nobody chose it.
 */
export const parseProjectProductSettings: (
  value: unknown,
) => ProjectProductSettings | null = (
  value: unknown,
): ProjectProductSettings | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const json: JSONObject = value as JSONObject;

  if (
    !Array.isArray(json["hidden"]) ||
    json["chosenBy"] === LEGACY_GOALS_CHOSEN_BY
  ) {
    return null;
  }

  const hidden: Array<ProductKey> = PRODUCT_KEYS.filter(
    (product: ProductKey): boolean => {
      return (
        isHideableProduct(product) &&
        parseProductKeys(json["hidden"]).includes(product)
      );
    },
  );

  return {
    hidden: hidden,
    keptHiddenWithData: toKeptHidden(
      parseProductKeys(json["keptHiddenWithData"]),
      hidden,
    ),
    // A member's, whatever it says: nothing else writes one.
    chosenBy: ProjectProductsChosenBy.Member,
    changedAt: typeof json["changedAt"] === "string" ? json["changedAt"] : null,
    changedByUserId:
      typeof json["changedByUserId"] === "string"
        ? json["changedByUserId"]
        : null,
  };
};

export const toProjectProductSettingsJSON: (
  settings: ProjectProductSettings,
) => JSONObject = (settings: ProjectProductSettings): JSONObject => {
  return {
    hidden: [...settings.hidden],
    keptHiddenWithData: [...settings.keptHiddenWithData],
    chosenBy: settings.chosenBy,
    changedAt: settings.changedAt,
    changedByUserId: settings.changedByUserId,
  };
};

// The products a project hides (none when nothing was chosen).
export const getHiddenProducts: (
  settings: ProjectProductSettings | null,
) => Array<ProductKey> = (
  settings: ProjectProductSettings | null,
): Array<ProductKey> => {
  return settings ? [...settings.hidden] : [];
};

export const isProductHidden: (
  settings: ProjectProductSettings | null,
  product: ProductKey,
) => boolean = (
  settings: ProjectProductSettings | null,
  product: ProductKey,
): boolean => {
  return getHiddenProducts(settings).includes(product);
};

/*
 * The settings after a member shows or hides several products at once
 * (such as toggling an entire category or hiding unused products on Project
 * Settings > Products). Hiding a product that has data keeps it hidden on
 * purpose (Home does not ask about it); showing one forgets that. A product
 * that can never be hidden is left as it is.
 */
export const withProductsShown: (data: {
  current: ProjectProductSettings | null;
  products: ReadonlyArray<ProductKey>;
  isShown: boolean;
  inUse: ReadonlyArray<ProductKey>;
  userId: string;
  now: Date;
}) => ProjectProductSettings = (data: {
  current: ProjectProductSettings | null;
  products: ReadonlyArray<ProductKey>;
  isShown: boolean;
  inUse: ReadonlyArray<ProductKey>;
  userId: string;
  now: Date;
}): ProjectProductSettings => {
  const hidden: Set<ProductKey> = new Set<ProductKey>(
    getHiddenProducts(data.current),
  );
  const kept: Set<ProductKey> = new Set<ProductKey>(
    data.current ? data.current.keptHiddenWithData : [],
  );

  for (const product of data.products) {
    if (!isHideableProduct(product)) {
      continue;
    }

    if (data.isShown) {
      hidden.delete(product);
      kept.delete(product);
    } else {
      hidden.add(product);

      if (data.inUse.includes(product)) {
        kept.add(product);
      }
    }
  }

  const hiddenList: Array<ProductKey> = PRODUCT_KEYS.filter(
    (product: ProductKey): boolean => {
      return hidden.has(product);
    },
  );

  return {
    hidden: hiddenList,
    keptHiddenWithData: toKeptHidden([...kept], hiddenList),
    chosenBy: ProjectProductsChosenBy.Member,
    changedAt: data.now.toISOString(),
    changedByUserId: data.userId,
  };
};

/*
 * The settings after a member replaces the whole list of hidden products at
 * once (a workspace preset or opting in while picking goals on a new
 * project). Any product already in use when hidden is kept hidden on purpose
 * so Home does not ask about it immediately; one that starts receiving data
 * later will still prompt on Home. Users, Teams and Project Settings are
 * never hidden.
 */
export const withHiddenProducts: (data: {
  hidden: ReadonlyArray<ProductKey>;
  inUse: ReadonlyArray<ProductKey>;
  userId: string;
  now: Date;
}) => ProjectProductSettings = (data: {
  hidden: ReadonlyArray<ProductKey>;
  inUse: ReadonlyArray<ProductKey>;
  userId: string;
  now: Date;
}): ProjectProductSettings => {
  const hiddenList: Array<ProductKey> = PRODUCT_KEYS.filter(
    (product: ProductKey): boolean => {
      return isHideableProduct(product) && data.hidden.includes(product);
    },
  );

  return {
    hidden: hiddenList,
    keptHiddenWithData: toKeptHidden(data.inUse, hiddenList),
    chosenBy: ProjectProductsChosenBy.Member,
    changedAt: data.now.toISOString(),
    changedByUserId: data.userId,
  };
};

/*
 * The settings after a member shows or hides one product: only that product
 * changes. Hiding a product that has data keeps it hidden on purpose (Home
 * does not ask about it); showing one forgets that. A product that can
 * never be hidden is left as it is.
 */
export const withProductShown: (data: {
  current: ProjectProductSettings | null;
  product: ProductKey;
  isShown: boolean;
  isInUse: boolean;
  userId: string;
  now: Date;
}) => ProjectProductSettings = (data: {
  current: ProjectProductSettings | null;
  product: ProductKey;
  isShown: boolean;
  isInUse: boolean;
  userId: string;
  now: Date;
}): ProjectProductSettings => {
  return withProductsShown({
    current: data.current,
    products: [data.product],
    isShown: data.isShown,
    inUse: data.isInUse ? [data.product] : [],
    userId: data.userId,
    now: data.now,
  });
};

// Every product shown again, by a member.
export const withEveryProductShown: (data: {
  userId: string;
  now: Date;
}) => ProjectProductSettings = (data: {
  userId: string;
  now: Date;
}): ProjectProductSettings => {
  return {
    hidden: [],
    keptHiddenWithData: [],
    chosenBy: ProjectProductsChosenBy.Member,
    changedAt: data.now.toISOString(),
    changedByUserId: data.userId,
  };
};

/*
 * The hidden products Home asks an admin about: hidden, in use, and not
 * kept hidden on purpose ("Logs is hidden in this project and has data").
 */
export const getHiddenProductsWithData: (data: {
  settings: ProjectProductSettings | null;
  inUse: ReadonlyArray<ProductKey>;
}) => Array<ProductKey> = (data: {
  settings: ProjectProductSettings | null;
  inUse: ReadonlyArray<ProductKey>;
}): Array<ProductKey> => {
  if (!data.settings) {
    return [];
  }

  const settings: ProjectProductSettings = data.settings;

  return settings.hidden.filter((product: ProductKey): boolean => {
    return (
      data.inUse.includes(product) &&
      !settings.keptHiddenWithData.includes(product)
    );
  });
};

/*
 * Where a product is drawn for this project, in order of strength:
 *
 *   1. Off: switched off on the server (#6815). Never drawn, not even
 *      pinned or under More products; #6815 also blocks its pages and API.
 *   2. Hidden: a member hid it on Project Settings > Products. Under More
 *      products, found by Search, still pinned by whoever pinned it - the
 *      same menu for every member.
 *   3. Listed: in its category, on Home and in Search's list. Every other
 *      product, whether it is in use, not set up yet or never opened.
 */
export enum ProductPlacement {
  Listed = "listed",
  Hidden = "hidden",
  Off = "off",
}

export const getProductPlacement: (data: {
  product: ProductKey;
  hidden: ReadonlyArray<ProductKey>;
  offOnServer?: ReadonlyArray<ProductKey> | undefined;
}) => ProductPlacement = (data: {
  product: ProductKey;
  hidden: ReadonlyArray<ProductKey>;
  offOnServer?: ReadonlyArray<ProductKey> | undefined;
}): ProductPlacement => {
  if ((data.offOnServer || []).includes(data.product)) {
    return ProductPlacement.Off;
  }

  if (isHideableProduct(data.product) && data.hidden.includes(data.product)) {
    return ProductPlacement.Hidden;
  }

  return ProductPlacement.Listed;
};
