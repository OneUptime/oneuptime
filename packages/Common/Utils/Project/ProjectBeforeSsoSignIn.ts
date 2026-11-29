import Project from "../../Models/DatabaseModels/Project";

/*
 * WHAT A SESSION IS TOLD OF A PROJECT BEFORE IT SIGNS IN WITH THE SSO THE
 * PROJECT REQUIRES (#11653).
 *
 * Nothing of the project but what sends the person to sign in with its SSO.
 * A request in that one project is refused (SsoAuthorizationException), and
 * the Dashboard's master page sends them to the project's SSO page, which
 * reads the providers it lists as root, by the project's id
 * (GET /identity/project-sign-in-methods/:projectId). What remains is the
 * project in their project list:
 *
 *   - A request across projects answers such a project with the SSO marker
 *     alone (UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission),
 *     which reads the columns UnAuthorizedSsoUserReadsGuard allows: the
 *     project's id, name and slug, and its sign-in rules. The mobile app's
 *     project list reads its four columns so, before it offers the sign-in.
 *   - The Dashboard's project list (ProjectAPI's list-user-projects) is read
 *     as root, so it is told only what its project picker draws of such a
 *     project, listed here: its id and name, and whether a master admin
 *     blocked it. A blocked project refuses its members before it asks for
 *     SSO, so that says nothing a request in the project would not. The
 *     plan, the trial, the products, the AI switch and the rest are read
 *     again once they have signed in, when the page loads the list anew.
 *
 * Kept free of server and React code, so the server and the tests read the
 * same list.
 */

// The columns the project list answers of such a project, as the picker draws them.
export const PROJECT_LIST_COLUMNS_BEFORE_SSO_SIGN_IN: ReadonlyArray<
  keyof Project & string
> = ["_id", "name", "isBlocked"];

/*
 * The project as the project list answers it to a session that has not
 * signed in with the SSO it requires: a new record with those columns of
 * `project` alone - nothing a later column, a relation it was read with or
 * a value set on it afterwards adds.
 */
export const getProjectBeforeSsoSignIn: (project: Project) => Project = (
  project: Project,
): Project => {
  const answered: Project = new Project();

  // Each value as it is - a project that is not blocked says so (false).
  const from: Record<string, unknown> = project as unknown as Record<
    string,
    unknown
  >;
  const to: Record<string, unknown> = answered as unknown as Record<
    string,
    unknown
  >;

  for (const column of PROJECT_LIST_COLUMNS_BEFORE_SSO_SIGN_IN) {
    if (from[column] !== undefined) {
      to[column] = from[column];
    }
  }

  return answered;
};
