import fs from "fs";
import path from "path";

const RUST_TEST_FILE: RegExp = /^(?:tests?|[a-z0-9_]+_tests?)\.rs$/;

function isRustTestFileName(fileName: string): boolean {
  return RUST_TEST_FILE.test(fileName);
}

function collectRustFilesInDir(directory: string): Array<string> {
  const entries: Array<fs.Dirent> = fs
    .readdirSync(directory, { withFileTypes: true })
    .sort((a: fs.Dirent, b: fs.Dirent) => {
      if (a.name === "mod.rs") {
        return -1;
      }

      if (b.name === "mod.rs") {
        return 1;
      }

      return a.name.localeCompare(b.name);
    });

  const files: Array<string> = [];

  for (const entry of entries) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...collectRustFilesInDir(fullPath));
    } else if (
      entry.isFile() &&
      entry.name.endsWith(".rs") &&
      !isRustTestFileName(entry.name)
    ) {
      files.push(fullPath);
    }
  }

  return files;
}

/**
 * List the production `.rs` files belonging to a Rust module, whether it lives
 * in a single `<stem>.rs` file, a Rust 2018 `<stem>.rs` + `<stem>/` pair, or a
 * directory module (`<stem>/` or `<stem>/mod.rs`). Excludes unit-test files
 * (`tests.rs`, `*_tests.rs`). Throws if no matching file or directory exists.
 */
export function listRustModuleFiles(modulePath: string): Array<string> {
  if (fs.existsSync(modulePath)) {
    const stats: fs.Stats = fs.statSync(modulePath);

    if (stats.isDirectory()) {
      return collectRustFilesInDir(modulePath);
    }

    if (path.basename(modulePath) === "mod.rs") {
      return collectRustFilesInDir(path.dirname(modulePath));
    }

    const files: Array<string> = [modulePath];

    if (modulePath.endsWith(".rs")) {
      const siblingDir: string = modulePath.slice(0, -3);

      if (fs.existsSync(siblingDir) && fs.statSync(siblingDir).isDirectory()) {
        files.push(...collectRustFilesInDir(siblingDir));
      }
    }

    return files;
  }

  if (modulePath.endsWith(".rs")) {
    const splitDir: string = modulePath.slice(0, -3);

    if (fs.existsSync(splitDir) && fs.statSync(splitDir).isDirectory()) {
      return collectRustFilesInDir(splitDir);
    }
  }

  throw new Error(`Rust module not found: ${modulePath}`);
}

/**
 * Read the combined production source of a Rust module across its root file
 * and all non-test submodule `.rs` files.
 */
export function readRustModuleSource(modulePath: string): string {
  return listRustModuleFiles(modulePath)
    .map((filePath: string) => {
      return fs.readFileSync(filePath, "utf8");
    })
    .join("\n");
}
