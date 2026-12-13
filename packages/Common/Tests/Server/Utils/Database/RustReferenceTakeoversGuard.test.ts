import DatabaseBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import ProjectReferencesService, {
  ProjectReferenceWrite,
} from "../../../../Server/Services/ProjectReferencesService";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST DATABASE LAYER LEAVES TO EACH SERVICE THE REFERENCES NODE DOES.
 *
 * A Node service that extends ProjectReferencesService may check some of
 * the records a write names itself (getRelationsCheckedByService,
 * getListsCheckedByService): the project check then leaves them to it, on
 * the writes the service says. Rust's ou-model-hooks declares each such
 * takeover in TAKEOVERS (service_references.rs) and checks those references
 * as the service does. This holds TAKEOVERS to the services as they load:
 * the same tables, the same relations and lists, on the same writes - every
 * write, creates only, or a person's creates only.
 */

const RUST_FILE: string = path.resolve(
  __dirname,
  "../../../../../../rust/crates/ou-model-hooks/src/service_references.rs",
);
const SERVICES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../Server/Services",
);

interface Takeover {
  table: string;
  relations: Array<string>;
  lists: Array<string>;
  on: string;
}

// What a service answers for the write it is asked about.
interface ServiceTakeovers {
  getRelationsCheckedByService(write?: ProjectReferenceWrite): Array<string>;
  getListsCheckedByService(write?: ProjectReferenceWrite): Array<string>;
}

const PERSON: DatabaseCommonInteractionProps = {
  tenantId: new ObjectID("11111111-1111-4111-8111-111111111111"),
  userId: new ObjectID("22222222-2222-4222-8222-222222222222"),
};
const ROOT: DatabaseCommonInteractionProps = { isRoot: true };

// The writes TakenOverOn tells apart, in this order.
const WRITES: Array<ProjectReferenceWrite> = [
  { kind: "create", props: PERSON },
  { kind: "create", props: ROOT },
  { kind: "update", props: PERSON },
  { kind: "update", props: ROOT },
];

// TakenOverOn: on which of WRITES a service checks its references itself.
const TAKEN_OVER_ON: Record<string, Array<boolean>> = {
  EveryWrite: [true, true, true, true],
  Creates: [true, true, false, false],
  PersonCreates: [true, false, false, false],
};

// A Rust string literal's text.
const STRING_LITERAL: RegExp = /"((?:[^"\\]|\\.)*)"/g;

function readStrings(text: string): Array<string> {
  return Array.from(text.matchAll(STRING_LITERAL)).map(
    (match: RegExpMatchArray): string => {
      return JSON.parse(`"${match[1]!}"`) as string;
    },
  );
}

function sorted(names: Array<string>): Array<string> {
  return [...names].sort((a: string, b: string): number => {
    return a < b ? -1 : a > b ? 1 : 0;
  });
}

// TAKEOVERS, with each list a constant names read from its constant.
function readRustTakeovers(): Array<Takeover> {
  const source: string = fs.readFileSync(RUST_FILE, "utf8");
  const constants: Map<string, Array<string>> = new Map<
    string,
    Array<string>
  >();

  for (const match of source.matchAll(
    /const ([A-Z_]+): \[&str; \d+\] =\s*\[([^\]]*)\];/g,
  )) {
    constants.set(match[1]!, readStrings(match[2]!));
  }

  const readList: (argument: string) => Array<string> = (
    argument: string,
  ): Array<string> => {
    if (argument.startsWith("&[")) {
      return readStrings(argument);
    }

    const names: Array<string> | undefined = constants.get(argument.slice(1));

    if (!names) {
      throw new Error(`service_references.rs has no list ${argument}`);
    }

    return names;
  };

  const start: number = source.indexOf("pub const TAKEOVERS:");

  if (start < 0) {
    throw new Error("service_references.rs does not define TAKEOVERS");
  }

  const body: string = source.slice(start, source.indexOf("\n];", start));

  return Array.from(
    body.matchAll(
      /Takeover::new\(\s*"([^"]+)",\s*(&\[[^\]]*\]|&[A-Z_]+),\s*(&\[[^\]]*\]|&[A-Z_]+),\s*TakenOverOn::(\w+),?\s*\)/g,
    ),
  ).map((match: RegExpMatchArray): Takeover => {
    return {
      table: match[1]!,
      relations: sorted(readList(match[2]!)),
      lists: sorted(readList(match[3]!)),
      on: match[4]!,
    };
  });
}

// A service file exports its instance as its default.
const DEFAULT_EXPORT: RegExp = /^export default\b/m;

// Every service instance Node exports that extends ProjectReferencesService.
function loadReferenceServices(): Array<
  ProjectReferencesService<DatabaseBaseModel>
> {
  return fs
    .readdirSync(SERVICES_DIRECTORY)
    .filter((file: string): boolean => {
      return (
        file.endsWith(".ts") &&
        DEFAULT_EXPORT.test(
          fs.readFileSync(path.join(SERVICES_DIRECTORY, file), "utf8"),
        )
      );
    })
    .map((file: string): unknown => {
      return (
        jest.requireActual(path.join(SERVICES_DIRECTORY, file)) as {
          default: unknown;
        }
      ).default;
    })
    .filter(
      (
        service: unknown,
      ): service is ProjectReferencesService<DatabaseBaseModel> => {
        return (
          service instanceof ProjectReferencesService &&
          service instanceof DatabaseService
        );
      },
    );
}

/*
 * What a service takes over, read by asking it about each write: the
 * relations and lists of the writes it takes any over on, which must be
 * the same on each, and which writes those are.
 */
function readNodeTakeover(
  service: ProjectReferencesService<DatabaseBaseModel>,
): Takeover | null {
  const takeovers: ServiceTakeovers = service as unknown as ServiceTakeovers;
  const table: string = service.getModel().tableName as string;
  const answers: Array<{ relations: Array<string>; lists: Array<string> }> =
    WRITES.map((write: ProjectReferenceWrite) => {
      return {
        relations: sorted(takeovers.getRelationsCheckedByService(write)),
        lists: sorted(takeovers.getListsCheckedByService(write)),
      };
    });
  const writes: Array<boolean> = answers.map(
    (answer: { relations: Array<string>; lists: Array<string> }): boolean => {
      return answer.relations.length + answer.lists.length > 0;
    },
  );
  const firstTakenOver: number = writes.indexOf(true);

  if (firstTakenOver < 0) {
    return null;
  }

  const answer: { relations: Array<string>; lists: Array<string> } =
    answers[firstTakenOver]!;

  for (const [index, other] of answers.entries()) {
    if (writes[index]) {
      // One takeover for every write it holds on: Rust cannot say another.
      expect({ table: table, ...other }).toEqual({ table: table, ...answer });
    }
  }

  const on: string | undefined = Object.keys(TAKEN_OVER_ON).find(
    (name: string): boolean => {
      return JSON.stringify(TAKEN_OVER_ON[name]) === JSON.stringify(writes);
    },
  );

  return {
    table: table,
    relations: answer.relations,
    lists: answer.lists,
    on: on || `writes ${JSON.stringify(writes)}`,
  };
}

describe("RustReferenceTakeoversGuard", () => {
  test("TAKEOVERS declares, in order, what each service checks itself and on which writes", () => {
    const rustTakeovers: Array<Takeover> = readRustTakeovers();
    const nodeTakeovers: Array<Takeover> = loadReferenceServices()
      .map(readNodeTakeover)
      .filter((takeover: Takeover | null): takeover is Takeover => {
        return takeover !== null;
      });

    expect(rustTakeovers.length).toBeGreaterThan(0);
    // Rust lists them by table, each once.
    const rustTables: Array<string> = rustTakeovers.map(
      (takeover: Takeover): string => {
        return takeover.table;
      },
    );
    expect(rustTables).toEqual(sorted(rustTables));
    expect(new Set(rustTables).size).toBe(rustTables.length);
    expect(rustTakeovers).toEqual(
      [...nodeTakeovers].sort((a: Takeover, b: Takeover): number => {
        return a.table < b.table ? -1 : a.table > b.table ? 1 : 0;
      }),
    );
  });
});
