import Project from "../../../Models/DatabaseModels/Project";
import ProjectService from "../../../Server/Services/ProjectService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ColumnLength from "../../../Types/Database/ColumnLength";
import ColumnType from "../../../Types/Database/ColumnType";
import TableColumnType from "../../../Types/Database/TableColumnType";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  CALL_MESSAGE_NOT_TEXT,
  CALL_MESSAGE_TEMPLATE_MAX_LENGTH,
} from "../../../Utils/Call/OnCallPageCallMessage";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A PROJECT MAY KEEP AS ITS CALL MESSAGE (#12547).
 *
 * The message every on-call page's call says about its record, in place of
 * the title. It is its owners' and admins' to write, as the project's other
 * call settings are, and its members' to read. The server keeps it trimmed,
 * keeps a blank one as none - calls then say the title - and refuses, with
 * what is wrong, a message too long to keep or with a variable no call can
 * say: through the API and Terraform as through the Dashboard, so nothing
 * is kept that a call would only skip.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0fa12547-0000-4000-8000-0000000000aa",
);

function columnOf(propertyName: string): ColumnMetadataArgs {
  const column: ColumnMetadataArgs | undefined = getMetadataArgsStorage()
    .filterColumns(Project)
    .find((candidate: ColumnMetadataArgs): boolean => {
      return candidate.propertyName === propertyName;
    });

  expect(column).toBeDefined();

  return column!;
}

function write(value: unknown): { callMessageTemplate?: unknown } {
  const data: { callMessageTemplate?: unknown } = {
    callMessageTemplate: value,
  };

  ProjectService.applyCallMessageTemplateRules(data);

  return data;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Project.callMessageTemplate: the column", () => {
  test("a long text of up to 500 characters, empty as every project starts", () => {
    const column: ColumnMetadataArgs = columnOf("callMessageTemplate");

    expect(column.options.type).toBe(ColumnType.LongText);
    expect(column.options.length).toBe(ColumnLength.LongText);
    expect(column.options.nullable).toBe(true);
    expect(column.options.default).toBeUndefined();
    expect(Number(ColumnLength.LongText)).toBe(
      CALL_MESSAGE_TEMPLATE_MAX_LENGTH,
    );

    const project: Project = new Project();

    expect(project.callMessageTemplate).toBeUndefined();
    expect(project.getTableColumnMetadata("callMessageTemplate").type).toBe(
      TableColumnType.LongText,
    );
    expect(project.getTableColumnMetadata("callMessageTemplate").title).toBe(
      "Call Message",
    );
    expect(project.getTableColumnMetadata("callMessageTemplate").required).toBe(
      false,
    );
  });

  test("written by the project's owners and admins, as its other call settings are, and read by its members", () => {
    const project: Project = new Project();
    const access: ReturnType<Project["getColumnAccessControlFor"]> =
      project.getColumnAccessControlFor("callMessageTemplate");

    expect(access?.update).toEqual([
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
    ]);
    expect(access?.create).toEqual([]);
    expect(access?.read).toEqual(
      expect.arrayContaining([
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.ProjectMember,
        Permission.ReadProject,
      ]),
    );
    expect(access).toEqual(project.getColumnAccessControlFor("callVoice"));
  });

  test("its description, which the API reference shows, holds no placeholder to be filled", () => {
    const description: string | undefined =
      new Project().getTableColumnMetadata("callMessageTemplate").description;

    expect(description).toBeTruthy();
    expect(description).not.toMatch(/[{}]/);
  });
});

describe("ProjectService.applyCallMessageTemplateRules", () => {
  test("a message is kept trimmed", () => {
    expect(
      write("  {{severity}} on {{resourcesAffected}}. {{title}}.\n")
        .callMessageTemplate,
    ).toBe("{{severity}} on {{resourcesAffected}}. {{title}}.");
  });

  test(`up to ${CALL_MESSAGE_TEMPLATE_MAX_LENGTH} characters is kept as written`, () => {
    expect(
      write("a".repeat(CALL_MESSAGE_TEMPLATE_MAX_LENGTH)).callMessageTemplate,
    ).toBe("a".repeat(CALL_MESSAGE_TEMPLATE_MAX_LENGTH));
  });

  test("one more is refused, with the most it may hold", () => {
    expect(() => {
      write("a".repeat(CALL_MESSAGE_TEMPLATE_MAX_LENGTH + 1));
    }).toThrow(
      new BadDataException(
        "A call message holds up to 500 characters. Make it shorter.",
      ),
    );
  });

  test("a variable no call can say is refused, naming it and every variable a call can say", () => {
    expect(() => {
      write("{{monitorName}} is down. {{title}}.");
    }).toThrow(
      new BadDataException(
        "{{monitorName}} is not something a call can say. A call message can say {{title}}, {{severity}}, {{resourcesAffected}}, {{state}}, {{number}}, {{description}}.",
      ),
    );
  });

  test("a blank or empty message is kept as none: calls say the title", () => {
    expect(write("  \n ").callMessageTemplate).toBeNull();
    expect(write("").callMessageTemplate).toBeNull();
    expect(write(null).callMessageTemplate).toBeNull();
  });

  test("anything but text is refused", () => {
    for (const value of [42, true, { text: "{{title}}" }, ["{{title}}"]]) {
      expect(() => {
        write(value);
      }).toThrow(CALL_MESSAGE_NOT_TEXT);
    }
  });

  test("a write that leaves it alone is not judged on it", () => {
    const data: { callMessageTemplate?: unknown } = {};

    expect(() => {
      ProjectService.applyCallMessageTemplateRules(data);
    }).not.toThrow();
    expect(data).toEqual({});
  });

  test("runs on every update of the project, before anything is read", async () => {
    const hooks: {
      onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<OnUpdate<Project>>;
    } = ProjectService as unknown as {
      onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<OnUpdate<Project>>;
    };
    const find: SpyInstance<typeof ProjectService.findBy> = jest.spyOn(
      ProjectService,
      "findBy",
    );

    await expect(
      hooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: {
          callMessageTemplate: "{{monitorName}} is down.",
        },
        props: { isRoot: true },
      } as unknown as UpdateBy<Project>),
    ).rejects.toThrow("is not something a call can say");
    expect(find).not.toHaveBeenCalled();
  });
});
