import { canUpdateProjectColumns } from "../../../Pages/Settings/ProjectColumnEditGate";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { TRUSTED_PROXIES_CARD_KEY } from "../SecurityTrustedProxiesCard";
import { TRUSTED_AUTOMATICALLY_CARD_KEY } from "./SecurityTrustedAutomaticallyCard";
import Project from "Common/Models/DatabaseModels/Project";
import Route from "Common/Types/API/Route";
import Permission from "Common/Types/Permission";
import PermissionGate from "Common/UI/Utils/PermissionGate";

/*
 * WHERE TRUSTED PROXIES ARE SET, AND WHO MAY SET THEM, for a page that
 * sends a person there (#11498, #11499): a case's Response Plan, beside the
 * block of an address that came through a proxy nothing vouches for, and
 * Security Events' Overview, while the project still trusts every private
 * address.
 *
 * Both cards sit under More settings on Security Events > Connections; a
 * link to a card's place opens the fold at that card
 * (Docs/ux/README.md#settings-and-danger).
 */

// What the reader may do with the project's Trusted Proxies and Private Addresses.
export interface TrustedProxiesAccess {
  mayRead: boolean;
  mayUpdate: boolean;
}

/*
 * The roles that may change them, as the columns' own update lists say:
 * what a sentence that asks one of them names.
 */
export const TRUSTED_PROXIES_EDITORS: ReadonlyArray<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
];

// As a column's own access control reads the reader's permissions.
export function getProjectColumnAccess(column: string): TrustedProxiesAccess {
  return {
    mayRead: PermissionGate.holdsAnyOf(
      new Project().getColumnAccessControlFor(column)?.read || [],
    ),
    mayUpdate: canUpdateProjectColumns([column]),
  };
}

export function getTrustedProxiesAccess(): TrustedProxiesAccess {
  return getProjectColumnAccess("securityTrustedProxies");
}

// A card under Connections' More settings: the fold, open at that card.
export function getConnectionsCardRoute(cardKey: string): Route {
  const connections: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.SECURITY_EVENTS_CONNECTIONS] as Route,
  ) as Route;

  return new Route(`${connections.toString()}#${cardKey}`);
}

export function getTrustedProxiesRoute(): Route {
  return getConnectionsCardRoute(TRUSTED_PROXIES_CARD_KEY);
}

export function getTrustedAutomaticallyRoute(): Route {
  return getConnectionsCardRoute(TRUSTED_AUTOMATICALLY_CARD_KEY);
}
