import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import { generateOpenAPISpec } from "../Core/OpenApiSpecRunner";

jest.mock("child_process", () => {
  return {
    execFileSync: jest.fn(),
  };
});

const mockedExecFileSync: jest.Mock = execFileSync as unknown as jest.Mock;

describe("OpenApiSpecRunner.generateOpenAPISpec", () => {
  let tempDir: string;

  beforeEach(() => {
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "openapi-runner-"));
    mockedExecFileSync.mockReset();
  });

  afterEach(() => {
    fs.rmSync(tempDir, { recursive: true, force: true });
  });

  test("passes the parent directory to --out when output filename is openapi.json", () => {
    const outputDir: string = path.join(tempDir, "Terraform");
    const outputPath: string = path.join(outputDir, "openapi.json");

    mockedExecFileSync.mockImplementation(
      (_cmd: string, args: Array<string>) => {
        const outDir: string = args[args.indexOf("--out") + 1]!;
        fs.writeFileSync(
          path.join(outDir, "openapi.json"),
          '{"openapi":"3.1.0"}\n',
        );
      },
    );

    generateOpenAPISpec(outputPath);

    expect(mockedExecFileSync).toHaveBeenCalledTimes(1);
    const [cmd, args]: [string, Array<string>] =
      mockedExecFileSync.mock.calls[0]!;
    expect(cmd).toBe("cargo");
    expect(args).toEqual([
      "run",
      "--bin",
      "oneuptime",
      "--",
      "generate",
      "openapi",
      "--out",
      outputDir,
    ]);
    expect(fs.statSync(outputPath).isFile()).toBe(true);
    expect(fs.readFileSync(outputPath, "utf-8")).toBe('{"openapi":"3.1.0"}\n');
  });

  test("moves generated openapi.json when caller asks for a custom filename", () => {
    const outputDir: string = path.join(tempDir, "Custom");
    const outputPath: string = path.join(outputDir, "custom-spec.json");

    mockedExecFileSync.mockImplementation(
      (_cmd: string, args: Array<string>) => {
        const outDir: string = args[args.indexOf("--out") + 1]!;
        fs.writeFileSync(
          path.join(outDir, "openapi.json"),
          '{"openapi":"3.1.0"}\n',
        );
      },
    );

    generateOpenAPISpec(outputPath);

    expect(fs.existsSync(path.join(outputDir, "openapi.json"))).toBe(false);
    expect(fs.statSync(outputPath).isFile()).toBe(true);
    expect(fs.readFileSync(outputPath, "utf-8")).toBe('{"openapi":"3.1.0"}\n');
  });
});
