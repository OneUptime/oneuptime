import IncidentPostmortemDocumentService from "./IncidentPostmortemDocumentService";
import IncidentService from "./IncidentService";
import ProjectReferencesService from "./ProjectReferencesService";
import Incident from "../../Models/DatabaseModels/Incident";
import Model from "../../Models/DatabaseModels/IncidentPostmortemVersion";
import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind } from "../Types/Database/Hooks";
import { applyIncidentRelatedRecordPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import BadDataException from "../../Types/Exception/BadDataException";
import PostmortemVersionKind from "../../Types/Incident/PostmortemVersionKind";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import {
  createYDocFromState,
  yDocToMarkdown,
} from "../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * THE EARLIER VERSIONS OF AN INCIDENT'S POSTMORTEM (IncidentPostmortemVersion,
 * #12076).
 *
 *   - Read like the incident: a private incident's versions are its own
 *     team's (applyIncidentRelatedRecordPrivacyFilter, as its notes are).
 *   - What a version says is read by OneUptime as the version is kept, from
 *     the postmortem's live document - edits not written back to the
 *     incident yet included - or its note when nobody has opened it to
 *     write together. A page's copy is never trusted for it.
 *   - A person keeps a Saved version, with a name, or a BeforeReplace one as
 *     a template, a draft by OneUptime AI or a restore is about to replace
 *     what is written. EditingSession versions are OneUptime's alone,
 *     kept as an editing session that changed the postmortem closes
 *     (keepEditingSessionVersion).
 */

export const MAX_POSTMORTEM_VERSION_NAME_LENGTH: number = 100;

const PERSON_KINDS: Array<PostmortemVersionKind> = [
  PostmortemVersionKind.Saved,
  PostmortemVersionKind.BeforeReplace,
];

const INCIDENT_KEYS: Array<string> = ["incidentId", "incident"];

export const readVersionKind: (value: unknown) => PostmortemVersionKind = (
  value: unknown,
): PostmortemVersionKind => {
  if (value === undefined || value === null || value === "") {
    return PostmortemVersionKind.Saved;
  }

  if (PERSON_KINDS.includes(value as PostmortemVersionKind)) {
    return value as PostmortemVersionKind;
  }

  throw new BadDataException(
    "A version you keep is Saved or BeforeReplace. OneUptime keeps the versions of editing sessions itself.",
  );
};

export const normalizeVersionName: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  if (typeof value !== "string") {
    return undefined;
  }

  const name: string = value.trim();

  if (!name) {
    return undefined;
  }

  if (name.length > MAX_POSTMORTEM_VERSION_NAME_LENGTH) {
    throw new BadDataException(
      `A version's name is at most ${MAX_POSTMORTEM_VERSION_NAME_LENGTH} characters. Shorten it, then save the version again.`,
    );
  }

  return name;
};

export class Service extends ProjectReferencesService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyIncidentRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return ["incidentId"];
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  /*
   * What the incident's postmortem says now: its live document, with the
   * edits not written back yet, or its note when it has none.
   */
  @CaptureSpan()
  public async readPostmortemMarkdown(incidentId: ObjectID): Promise<string> {
    // The document's state with the edits waiting in its log (#12174).
    const state: string | null =
      await IncidentPostmortemDocumentService.readDocumentState({
        incidentId: incidentId,
      });

    if (state) {
      return yDocToMarkdown(createYDocFromState(state));
    }

    const incident: Incident | null = await IncidentService.findOneById({
      id: incidentId,
      select: { postmortemNote: true },
      props: { isRoot: true },
    });

    return incident?.postmortemNote || "";
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    const data: Record<string, unknown> = createBy.data as unknown as Record<
      string,
      unknown
    >;
    const isOneUptime: boolean = Boolean(
      createBy.props.isRoot || createBy.props.isMasterAdmin,
    );

    const incidentId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      data,
      INCIDENT_KEYS,
      "Incident",
    );

    data["name"] = normalizeVersionName(data["name"]) || null;

    if (isOneUptime && data["kind"] === PostmortemVersionKind.EditingSession) {
      createBy.data.kind = PostmortemVersionKind.EditingSession;
    } else {
      createBy.data.kind = readVersionKind(data["kind"]);
    }

    // OneUptime's own versions say what they were handed; a person's is read now.
    if (!isOneUptime || typeof data["markdown"] !== "string") {
      if (!incidentId) {
        throw new BadDataException(
          "A version names the incident whose postmortem it keeps.",
        );
      }

      createBy.data.markdown = await this.readPostmortemMarkdown(incidentId);
    }

    if (!isOneUptime || !Array.isArray(data["editorUserIds"])) {
      createBy.data.editorUserIds = createBy.props.userId
        ? [createBy.props.userId.toString().toLowerCase()]
        : [];
    }

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyIncidentRelatedRecordPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );

    return { deleteBy, carryForward: null };
  }

  /*
   * The version an editing session that changed the postmortem leaves: what
   * it said once people stopped, with who had been writing it, as the last
   * of them kept it.
   */
  @CaptureSpan()
  public async keepEditingSessionVersion(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    markdown: string;
    editorUserIds: Array<ObjectID>;
    lastEditedByUserId: ObjectID | null;
  }): Promise<Model> {
    const version: Model = new Model();
    version.projectId = data.projectId;
    version.incidentId = data.incidentId;
    version.markdown = data.markdown;
    version.kind = PostmortemVersionKind.EditingSession;
    version.editorUserIds = data.editorUserIds.map((id: ObjectID): string => {
      return id.toString().toLowerCase();
    });

    return await this.create({
      data: version,
      props: {
        isRoot: true,
        tenantId: data.projectId,
        userId: data.lastEditedByUserId || undefined,
      },
    });
  }
}

export default new Service();
