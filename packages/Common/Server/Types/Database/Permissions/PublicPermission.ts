import DatabaseRequestType from "../../BaseDatabase/DatabaseRequestType";
import TablePermission from "./TablePermission";
import { DatabaseBaseModelType } from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import NotAuthenticatedException from "../../../../Types/Exception/NotAuthenticatedException";
import Permission from "../../../../Types/Permission";

export default class PublicPermission {
  public static isPublicPermissionAllowed(
    modelType: DatabaseBaseModelType,
    type: DatabaseRequestType,
  ): boolean {
    let isPublicAllowed: boolean = false;
    isPublicAllowed = TablePermission.getTablePermission(
      modelType,
      type,
    ).includes(Permission.Public);
    return isPublicAllowed;
  }

  /*
   * Whether checkIfUserIsLoggedIn refuses the props: the table is not
   * Public for the request, and the caller presented neither a session nor
   * an API key. The plan a read needs is not read for them
   * (CallerPlan.withPlanFor): the read refuses them before it weighs one.
   */
  public static isRefusedAsNotSignedIn(
    modelType: DatabaseBaseModelType,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): boolean {
    return (
      !PublicPermission.isPublicPermissionAllowed(modelType, type) &&
      !props.userId &&
      /*
       * An API key or a workflow step: signed in, though not as a person.
       * Its permission rows decide the rest.
       */
      !DatabaseCommonInteractionPropsUtil.isProjectPrincipalWithoutPerson(props)
    );
  }

  public static checkIfUserIsLoggedIn(
    modelType: DatabaseBaseModelType,
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): void {
    if (props.isRoot) {
      return;
    }

    // 1 CHECK: PUBLIC check -- Check if this is a public request and if public is allowed.

    if (PublicPermission.isRefusedAsNotSignedIn(modelType, props, type)) {
      /*
       * The record is not publicly accessible and the caller presented
       * neither a session nor an API key. Name both, the way the analytics
       * counterpart of this check already does — the old wording talked only
       * about logging in, which reads as an RBAC failure on the named model
       * to anyone authenticating by key, and repeatedly sent API callers off
       * to audit permissions when their key had simply not arrived.
       */
      throw new NotAuthenticatedException(
        `Authenticated user or a valid API key is needed to ${type} record of ${
          new modelType().singularName
        }.`,
      );
    }
  }
}
