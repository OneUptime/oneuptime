import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Select from "../../../Types/BaseDatabase/Select";
import RecordActorType from "../../../Types/Database/RecordActor";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../Utils/PermissionGate";
import RecordsById from "../../Utils/RecordsById";
import { RecordActivityActor } from "../Detail/DetailRecordActivity";
import { loadRecordCreators } from "../ModelTable/LazyRecordCreators";
import { MutableRefObject, useEffect, useRef, useState } from "react";

/*
 * THE NAMES OF THE API KEYS AND WORKFLOWS A LIST'S ROWS SAY MADE THEM
 * (#22020), as a record's own line names them (UseRecordActivity):
 * "Terraform (API key)" for a reader who may read the project's keys, and
 * "API key" for anyone else.
 *
 * A row holds the key's id. The names are read as the rows land - each id
 * once, one request for the keys and one for the workflows - and kept for
 * as long as the list is there. A name that could not be read leaves the
 * kind, which is true by itself.
 *
 * The two models are loaded with the first row that names a key or a
 * workflow (LazyRecordCreators).
 */
export interface RecordActorNames {
  // The name of an API key or a workflow, by its id, once it is read.
  getName: (actorId: string) => string | undefined;
  // Reads the names of these that are not read yet.
  readNames: (actors: ReadonlyArray<RecordActivityActor | null>) => void;
  // Goes up as names arrive, for a list that keeps its cells.
  version: number;
}

const NAMED_ACTORS: ReadonlyArray<{
  type: RecordActorType;
  model: "ApiKey" | "Workflow";
}> = [
  { type: RecordActorType.ApiKey, model: "ApiKey" },
  { type: RecordActorType.Workflow, model: "Workflow" },
];

const useRecordActorNames: (data: {
  // The API the list reads its rows through.
  modelAPI: typeof ModelAPI;
}) => RecordActorNames = (data: {
  modelAPI: typeof ModelAPI;
}): RecordActorNames => {
  const names: MutableRefObject<Map<string, string>> = useRef<
    Map<string, string>
  >(new Map<string, string>());
  // Every id asked for, so one that names nothing is asked for once.
  const askedIds: MutableRefObject<Set<string>> = useRef<Set<string>>(
    new Set<string>(),
  );
  const isShown: MutableRefObject<boolean> = useRef<boolean>(true);
  const [version, setVersion] = useState<number>(0);

  // One function for the list's life: its columns are kept, and hold it.
  const getName: MutableRefObject<RecordActorNames["getName"]> = useRef<
    RecordActorNames["getName"]
  >((actorId: string): string | undefined => {
    return names.current.get(actorId);
  });

  useEffect(() => {
    isShown.current = true;

    return () => {
      isShown.current = false;
    };
  }, []);

  const readNamesOf: (
    model: "ApiKey" | "Workflow",
    ids: Array<string>,
  ) => Promise<void> = async (
    model: "ApiKey" | "Workflow",
    ids: Array<string>,
  ): Promise<void> => {
    let records: Array<BaseModel> = [];

    try {
      const modelType: { new (): BaseModel } = (await loadRecordCreators())[
        model
      ];

      if (!PermissionGate.canReadColumn(new modelType(), "name")) {
        return;
      }

      records = await RecordsById.read<BaseModel>({
        modelType: modelType,
        ids: ids,
        select: { name: true } as Select<BaseModel>,
        modelAPI: data.modelAPI,
      });
    } catch {
      // Not readable, or gone: its kind still says what it was.
      return;
    }

    for (const record of records) {
      const name: string = String(
        (record as unknown as { name?: unknown }).name || "",
      ).trim();

      if (record._id && name) {
        names.current.set(record._id.toString(), name);
      }
    }

    if (isShown.current && records.length > 0) {
      setVersion((current: number): number => {
        return current + 1;
      });
    }
  };

  const readNames: RecordActorNames["readNames"] = (
    actors: ReadonlyArray<RecordActivityActor | null>,
  ): void => {
    for (const named of NAMED_ACTORS) {
      const ids: Array<string> = [];

      for (const actor of actors) {
        if (
          actor?.type === named.type &&
          actor.actorId &&
          !askedIds.current.has(actor.actorId)
        ) {
          askedIds.current.add(actor.actorId);
          ids.push(actor.actorId);
        }
      }

      if (ids.length > 0) {
        void readNamesOf(named.model, ids);
      }
    }
  };

  return {
    getName: getName.current,
    readNames: readNames,
    version: version,
  };
};

export default useRecordActorNames;
