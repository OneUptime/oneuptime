import { execFileSync } from "child_process";
import fs from "fs";
import path from "path";

export function generateOpenAPISpec(outputPath: string): void {
  const repoRoot: string = path.resolve(__dirname, "../../..");
  const rustDir: string = path.join(repoRoot, "rust");
  fs.mkdirSync(path.dirname(outputPath), { recursive: true });
  execFileSync(
    "cargo",
    [
      "run",
      "--bin",
      "oneuptime",
      "--",
      "generate",
      "openapi",
      "--out",
      outputPath,
    ],
    {
      cwd: rustDir,
      stdio: "inherit",
    },
  );
}
