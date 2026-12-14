import { execFileSync } from "child_process";
import fs from "fs";
import path from "path";

const GENERATED_OPENAPI_FILENAME: string = "openapi.json";

export function generateOpenAPISpec(outputPath: string): void {
  const repoRoot: string = path.resolve(__dirname, "../../..");
  const rustDir: string = path.join(repoRoot, "rust");
  const outputDir: string = path.dirname(outputPath);

  fs.mkdirSync(outputDir, { recursive: true });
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
      outputDir,
    ],
    {
      cwd: rustDir,
      stdio: "inherit",
    },
  );

  const generatedPath: string = path.join(
    outputDir,
    GENERATED_OPENAPI_FILENAME,
  );
  if (path.basename(outputPath) !== GENERATED_OPENAPI_FILENAME) {
    fs.renameSync(generatedPath, outputPath);
  }
}
