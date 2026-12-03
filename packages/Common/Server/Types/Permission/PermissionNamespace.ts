enum PermissionNamespace {
  /*
   * A user's global permission set, which holds the projects they belong
   * to, cached under user-<userId> (UserPermissionUtil
   * .cacheUserGlobalAccessPermission). Other keys start with "user-" too
   * (user-last-active-<userId>, ...): only one with nothing but a user's id
   * after it is a global set.
   */
  GlobalPermission = "user",
  // A member's permission set in one project: project-permissions-<userId>:<projectId>.
  ProjectPermission = "project-permissions",
}

export default PermissionNamespace;
