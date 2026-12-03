import { createSpinner, Spinner } from "../Utils/Spinner";

class MockTtyStream {
  public isTTY: boolean;
  public writes: Array<string> = [];

  public constructor(isTTY: boolean) {
    this.isTTY = isTTY;
  }

  public write(chunk: string): boolean {
    this.writes.push(chunk);
    return true;
  }
}

describe("Spinner", () => {
  let originalNoColor: string | undefined;
  let originalArgv: Array<string>;

  beforeEach(() => {
    originalNoColor = process.env["NO_COLOR"];
    originalArgv = [...process.argv];
    delete process.env["NO_COLOR"];
    process.argv = ["node", "oneuptime"];
  });

  afterEach(() => {
    if (originalNoColor !== undefined) {
      process.env["NO_COLOR"] = originalNoColor;
    } else {
      delete process.env["NO_COLOR"];
    }
    process.argv = originalArgv;
  });

  it("writes spinner frames to a TTY stderr stream and clears the line on stop", () => {
    const stream: MockTtyStream = new MockTtyStream(true);
    const spinner: Spinner = createSpinner("Verifying...", {
      stream: stream as unknown as NodeJS.WriteStream,
    });

    expect(spinner.enabled).toBe(true);
    spinner.start();
    expect(stream.writes[0]).toContain("Verifying...");

    spinner.update("Fetching incidents... (100 fetched)");
    expect(stream.writes[1]).toContain("100 fetched");

    spinner.stop();
    expect(stream.writes[stream.writes.length - 1]).toBe("\r\x1b[2K");
  });

  it("is disabled when stderr is not a TTY", () => {
    const stream: MockTtyStream = new MockTtyStream(false);
    const spinner: Spinner = createSpinner("Loading...", {
      stream: stream as unknown as NodeJS.WriteStream,
    });

    expect(spinner.enabled).toBe(false);
    spinner.start();
    spinner.update("Still loading...");
    spinner.stop();
    expect(stream.writes).toEqual([]);
  });

  it("is disabled when NO_COLOR is set or --json is in argv", () => {
    const stream: MockTtyStream = new MockTtyStream(true);

    process.env["NO_COLOR"] = "1";
    const noColorSpinner: Spinner = createSpinner("Loading...", {
      stream: stream as unknown as NodeJS.WriteStream,
    });
    expect(noColorSpinner.enabled).toBe(false);
    noColorSpinner.start();
    noColorSpinner.stop();

    delete process.env["NO_COLOR"];
    process.argv = ["node", "oneuptime", "doctor", "--json"];
    const jsonSpinner: Spinner = createSpinner("Loading...", {
      stream: stream as unknown as NodeJS.WriteStream,
    });
    expect(jsonSpinner.enabled).toBe(false);
    jsonSpinner.start();
    jsonSpinner.stop();

    expect(stream.writes).toEqual([]);
  });
});
