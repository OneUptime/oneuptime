import GenericFunction from "../../GenericFunction";

export interface OwnedThroughMetadata {
  /*
   * The column naming the record this model's rows take their owners from -
   * or, where a row can have several, the relation listing them (an
   * announcement's status pages).
   */
  fkColumn: string;
  /*
   * A second column naming such a record, for a model whose rows belong to
   * two of them alike: the other end of a link between two network devices.
   * Owned scope reaches a row through either.
   */
  orFkColumn?: string | undefined;
  /*
   * The parent resource type(s) whose ownership grants access to this
   * model's rows. Usually one (e.g. Monitor), but a polymorphic FK can
   * inherit ownership from several resource types — e.g. a telemetry
   * row's serviceId may reference a Service, Host, DockerHost or
   * KubernetesCluster, so Owned scope unions the owned ids across all of
   * them.
   */
  parentModels: Array<GenericFunction>;
  /*
   * When true, rows whose fkColumn equals the tenant (project) id itself
   * are also visible under Owned scope. Telemetry with no owning resource
   * (the unattributed "Unknown" bucket) is tagged with the projectId in
   * place of a resource id; it belongs to the project, not any single
   * owner, so every in-project user with the table permission may see it.
   */
  includeProjectScope: boolean;
  /*
   * When true, the fkColumn names a record of the parent models and of no
   * other kind (a monitor log's monitor, an SLO history row's SLO), so an
   * analytics read is scoped by those parents alone. Without it, an
   * analytics row's key is a telemetry resource id of any telemetry-owning
   * kind (a log's primaryEntityId names a service, a host, a cluster ...),
   * and the scope is resolved across every such kind.
   */
  onlyParentModels: boolean;
  /*
   * When true, rows whose fkColumn is empty are about no owning resource:
   * they belong to the project, not to any one owner, and stay visible
   * under Owned scope beside the rows of the resources the user owns (an
   * announcement on no status page). Without it such a row is visible to
   * no Owned-scoped user.
   */
  includeUnattributed: boolean;
  /*
   * The column that says which kind of record the fkColumn names, by its
   * table, or "Project" for a row about the project itself. A row that says
   * nothing here is visible only to a caller whose access nothing narrows
   * (what an AI insight is about).
   */
  kindColumn?: string | undefined;
}

export interface OwnedThroughOptions {
  orFkColumn?: string;
  includeProjectScope?: boolean;
  onlyParentModels?: boolean;
  includeUnattributed?: boolean;
  kindColumn?: string;
}

export default (
  fkColumn: string,
  parentModel: GenericFunction | Array<GenericFunction>,
  options?: OwnedThroughOptions,
) => {
  return (ctr: GenericFunction) => {
    ctr.prototype.ownedThrough = {
      fkColumn,
      orFkColumn: options?.orFkColumn,
      parentModels: Array.isArray(parentModel) ? parentModel : [parentModel],
      includeProjectScope: options?.includeProjectScope ?? false,
      onlyParentModels: options?.onlyParentModels ?? false,
      includeUnattributed: options?.includeUnattributed ?? false,
      kindColumn: options?.kindColumn,
    };
  };
};
