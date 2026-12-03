import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { ReactElement } from "react";

/*
 * IMPORT JSON'S DIALOG LOADS WHEN IT IS OPENED (#12634).
 *
 * A table that offers Import JSON drew its dialog from a static import, so
 * the dialog, its code editor and the YAML reader the editor checks with
 * came with every page that draws a table. The table loads it when Import
 * JSON is pressed now. These drive the real ModelTable: the table it draws
 * is a stand-in that draws the card's buttons, and the dialog a stand-in
 * that counts its loads and answers as the real one does (onClose,
 * onImportComplete). The first case fails on the static import, which
 * loads the dialog as the table's module loads.
 */

interface CardButton {
  title: string;
  disabled?: boolean | undefined;
  onClick?: (() => void) | undefined;
}

interface TableStandInProps {
  cardProps?: { buttons?: Array<CardButton> } | undefined;
  refreshToggle?: string | undefined;
}

interface ImportDialogProps {
  modelType: { new (): { tableName?: string | undefined } };
  onClose: () => void;
  onImportComplete: (result: {
    successCount: number;
    failures: Array<unknown>;
  }) => void;
}

// What the stand-ins saw; on globalThis, as the dialog's factory may run before this file's own code.
interface Seen {
  importDialogLoads: number;
  tableProps: Array<TableStandInProps>;
}

const seen: () => Seen = (): Seen => {
  const holder: { modelTableImportSeen?: Seen } = globalThis as unknown as {
    modelTableImportSeen?: Seen;
  };

  if (!holder.modelTableImportSeen) {
    holder.modelTableImportSeen = { importDialogLoads: 0, tableProps: [] };
  }

  return holder.modelTableImportSeen;
};

jest.mock("../../../../UI/Components/ModelTable/BaseModelTable", () => {
  return {
    __esModule: true,
    default: (props: TableStandInProps): ReactElement => {
      (
        globalThis as unknown as { modelTableImportSeen: Seen }
      ).modelTableImportSeen.tableProps.push(props);

      return (
        <div data-testid="table-stand-in">
          {(props.cardProps?.buttons || []).map(
            (button: CardButton): ReactElement => {
              return (
                <button
                  key={button.title}
                  type="button"
                  disabled={button.disabled}
                  onClick={() => {
                    button.onClick?.();
                  }}
                >
                  {button.title}
                </button>
              );
            },
          )}
        </div>
      );
    },
  };
});

jest.mock("../../../../UI/Components/ImportExport/ImportModelsModal", () => {
  const holder: { modelTableImportSeen?: Seen } = globalThis as unknown as {
    modelTableImportSeen?: Seen;
  };

  if (!holder.modelTableImportSeen) {
    holder.modelTableImportSeen = { importDialogLoads: 0, tableProps: [] };
  }

  holder.modelTableImportSeen.importDialogLoads++;

  return {
    __esModule: true,
    default: (props: ImportDialogProps): ReactElement => {
      return (
        <div role="dialog" aria-label="Import JSON">
          <span data-testid="import-dialog-table">
            {new props.modelType().tableName}
          </span>
          <button type="button" onClick={props.onClose}>
            Close the import
          </button>
          <button
            type="button"
            onClick={() => {
              props.onImportComplete({ successCount: 2, failures: [] });
            }}
          >
            Finish an import of two
          </button>
          <button
            type="button"
            onClick={() => {
              props.onImportComplete({ successCount: 0, failures: [{}] });
            }}
          >
            Finish an import of none
          </button>
        </div>
      );
    },
  };
});

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return ["ProjectOwner"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import ModelTable, {
  ComponentProps as ModelTableProps,
} from "../../../../UI/Components/ModelTable/ModelTable";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import Monitor from "../../../../Models/DatabaseModels/Monitor";

const drawTable: () => void = (): void => {
  render(
    <ModelTable<Monitor>
      {...({
        modelType: Monitor,
        id: "monitors-table",
        name: "Monitors",
        singularName: "Monitor",
        pluralName: "Monitors",
        columns: [],
        filters: [],
        formFields: [],
        enableJsonImportExport: true,
        isDeleteable: false,
        isEditable: false,
        isCreateable: false,
        isViewable: false,
      } as unknown as ModelTableProps<Monitor>)}
    />,
  );
};

const lastRefreshToggle: () => string | undefined = (): string | undefined => {
  const tableProps: Array<TableStandInProps> = seen().tableProps;

  return tableProps[tableProps.length - 1]?.refreshToggle;
};

beforeEach(() => {
  seen().tableProps.length = 0;
  jest
    .spyOn(PermissionGate, "check")
    .mockReturnValue({ isAllowed: true } as ReturnType<
      typeof PermissionGate.check
    >);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Import JSON on a table", () => {
  test("the dialog's code is not loaded with the table, and loads when Import JSON is pressed", async () => {
    drawTable();

    expect(screen.getByRole("button", { name: "Import JSON" })).toBeEnabled();
    expect(seen().importDialogLoads).toBe(0);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Import JSON" }));

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Import JSON",
    });

    expect(seen().importDialogLoads).toBe(1);
    // About the table's own model.
    expect(dialog).toHaveTextContent(new Monitor().tableName!);
  });

  test("closes, and opens again from its loaded code", async () => {
    drawTable();

    fireEvent.click(screen.getByRole("button", { name: "Import JSON" }));
    await screen.findByRole("dialog", { name: "Import JSON" });

    fireEvent.click(screen.getByRole("button", { name: "Close the import" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Import JSON" }));
    expect(
      await screen.findByRole("dialog", { name: "Import JSON" }),
    ).toBeInTheDocument();
    // Loaded once, in the first case or this one, however often it opens.
    expect(seen().importDialogLoads).toBe(1);
  });

  test("an import that made records reads the table again, and one that made none does not", async () => {
    drawTable();

    fireEvent.click(screen.getByRole("button", { name: "Import JSON" }));
    await screen.findByRole("dialog", { name: "Import JSON" });

    const before: string | undefined = lastRefreshToggle();

    fireEvent.click(
      screen.getByRole("button", { name: "Finish an import of none" }),
    );
    expect(lastRefreshToggle()).toBe(before);

    fireEvent.click(
      screen.getByRole("button", { name: "Finish an import of two" }),
    );
    expect(lastRefreshToggle()).not.toBe(before);
  });

  test("a person who may not add records is offered Import JSON disabled, and pressing it opens nothing", () => {
    jest.restoreAllMocks();
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: "You need the Create permission on monitors.",
    } as ReturnType<typeof PermissionGate.check>);

    drawTable();

    const button: HTMLElement = screen.getByRole("button", {
      name: "Import JSON",
    });

    expect(button).toBeDisabled();
    fireEvent.click(button);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});
