import { execFile, execFileSync, spawn } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import { generateSineTonePcm16, parseWavToPcm16Mono8k } from "./G711Codec";

/*
 * OFFLINE MULTI-BACKEND TEXT-TO-SPEECH SYNTHESIZER (ZERO CLOUD CALLS).
 *
 * Priority:
 *   1. Piper ONNX neural TTS binary + local model in PIPER_VOICES_DIR
 *   2. eSpeak-NG local binary (multilingual, tiny footprint)
 *   3. Deterministic synthetic PCM16 tone fallback (for tests or minimal setups)
 *
 * Always invokes child binaries via execFile/spawn (never a shell) to prevent
 * command injection from alert text.
 */

export type TtsBackendKind = "piper" | "espeak-ng" | "synthetic";

export interface TtsEngineConfig {
  enginePreference?: "auto" | TtsBackendKind | undefined;
  piperBinary?: string | undefined;
  piperVoicesDir?: string | undefined;
  espeakBinary?: string | undefined;
}

export interface TtsVoicesInfo {
  activeEngine: TtsBackendKind;
  piperBinaryAvailable: boolean;
  piperVoices: Array<string>;
  orphanedPiperVoices: Array<string>;
  espeakAvailable: boolean;
  warning?: string | undefined;
}

interface PiperVoicesScanResult {
  validModels: Array<string>;
  orphanedModels: Array<string>;
}

const SAFE_LANG_PATTERN: RegExp = /^[a-zA-Z]{2,3}(?:[-_][a-zA-Z0-9]{2,4})?$/;

function isBinaryAvailable(bin: string): boolean {
  try {
    execFileSync("which", [bin], { stdio: "ignore" });
    return true;
  } catch {
    return fs.existsSync(bin);
  }
}

function scanPiperOnnxModels(voicesDir: string): PiperVoicesScanResult {
  if (!voicesDir || !fs.existsSync(voicesDir)) {
    return { validModels: [], orphanedModels: [] };
  }

  try {
    const entries: Array<string> = fs.readdirSync(voicesDir);
    const entrySet: Set<string> = new Set(entries);
    const validModels: Array<string> = [];
    const orphanedModels: Array<string> = [];

    for (const name of entries.sort()) {
      if (!name.endsWith(".onnx")) {
        continue;
      }

      const sidecar: string = `${name}.json`;
      if (entrySet.has(sidecar)) {
        validModels.push(name);
      } else {
        orphanedModels.push(name);
      }
    }

    return { validModels, orphanedModels };
  } catch {
    return { validModels: [], orphanedModels: [] };
  }
}

export default class TtsEngine {
  private readonly enginePreference: "auto" | TtsBackendKind;
  private readonly piperBinary: string;
  private readonly piperVoicesDir: string;
  private readonly espeakBinary: string;

  public constructor(config?: TtsEngineConfig) {
    this.enginePreference = config?.enginePreference || "auto";
    this.piperBinary = config?.piperBinary || "piper";
    this.piperVoicesDir = config?.piperVoicesDir || "/voices";
    this.espeakBinary = config?.espeakBinary || "espeak-ng";
  }

  public inspect(): TtsVoicesInfo {
    const { validModels, orphanedModels }: PiperVoicesScanResult =
      scanPiperOnnxModels(this.piperVoicesDir);
    const piperBinaryAvailable: boolean = isBinaryAvailable(this.piperBinary);
    const hasPiper: boolean = validModels.length > 0 && piperBinaryAvailable;
    const hasEspeak: boolean = isBinaryAvailable(this.espeakBinary);

    let activeEngine: TtsBackendKind = "synthetic";

    if (this.enginePreference === "synthetic") {
      activeEngine = "synthetic";
    } else if (this.enginePreference === "piper") {
      if (hasPiper) {
        activeEngine = "piper";
      } else if (hasEspeak) {
        activeEngine = "espeak-ng";
      }
    } else if (this.enginePreference === "espeak-ng" && hasEspeak) {
      activeEngine = "espeak-ng";
    } else if (this.enginePreference === "auto") {
      if (hasPiper) {
        activeEngine = "piper";
      } else if (hasEspeak) {
        activeEngine = "espeak-ng";
      }
    }

    const warnings: Array<string> = [];

    if (this.enginePreference === "piper" && !hasPiper) {
      if (!piperBinaryAvailable) {
        warnings.push(
          `TTS_ENGINE=piper requested, but the "${this.piperBinary}" binary is unavailable; falling back to ${activeEngine}.`,
        );
      } else if (validModels.length === 0) {
        warnings.push(
          `TTS_ENGINE=piper requested, but no valid .onnx + .onnx.json voice pair was found in ${this.piperVoicesDir}; falling back to ${activeEngine}.`,
        );
      }
    } else if (
      this.enginePreference !== "synthetic" &&
      validModels.length > 0 &&
      !piperBinaryAvailable
    ) {
      warnings.push(
        `Found ${validModels.length} Piper model(s) in ${this.piperVoicesDir}, but the "${this.piperBinary}" binary is not available on PATH; falling back to ${activeEngine}.`,
      );
    }

    if (orphanedModels.length > 0) {
      warnings.push(
        `Ignored Piper model(s) missing paired .onnx.json metadata in ${this.piperVoicesDir}: ${orphanedModels.join(", ")}.`,
      );
    }

    return {
      activeEngine,
      piperBinaryAvailable,
      piperVoices: validModels,
      orphanedPiperVoices: orphanedModels,
      espeakAvailable: hasEspeak,
      ...(warnings.length > 0 ? { warning: warnings.join(" ") } : {}),
    };
  }

  public resolvePiperModel(language?: string | undefined): string | null {
    const { validModels }: PiperVoicesScanResult = scanPiperOnnxModels(
      this.piperVoicesDir,
    );
    if (validModels.length === 0) {
      return null;
    }
    return this.pickPiperModel(language, validModels);
  }

  public async synthesizeToPcm16Mono8k(
    text: string,
    language?: string | undefined,
  ): Promise<Int16Array> {
    const cleanText: string = (text || "OneUptime alert notification.")
      .replace(/\0/g, " ")
      .trim()
      .slice(0, 4096);
    const info: TtsVoicesInfo = this.inspect();

    if (info.activeEngine === "piper") {
      try {
        return await this.runPiper(cleanText, language, info.piperVoices);
      } catch {
        // Fall through to eSpeak-NG or synthetic fallback if Piper fails at runtime.
      }
    }

    if (info.activeEngine === "espeak-ng" || info.espeakAvailable) {
      if (this.enginePreference !== "synthetic") {
        try {
          return await this.runEspeak(cleanText, language);
        } catch {
          // Fall through to synthetic tone fallback.
        }
      }
    }

    // Deterministic offline PCM16 tone sequence (400ms–1200ms)
    const durationMs: number = Math.min(
      1200,
      Math.max(200, cleanText.length * 10),
    );
    return generateSineTonePcm16(durationMs, 440, 8000, 9000);
  }

  private pickPiperModel(
    language: string | undefined,
    models: Array<string>,
  ): string {
    const langPrefix: string = (language || "en")
      .toLowerCase()
      .replace("-", "_");
    const primary: string = langPrefix.split("_")[0] || "en";

    const exact: string | undefined = models.find((m: string): boolean => {
      return m.toLowerCase().startsWith(langPrefix);
    });

    if (exact) {
      return path.join(this.piperVoicesDir, exact);
    }

    const byPrimary: string | undefined = models.find((m: string): boolean => {
      return m.toLowerCase().startsWith(`${primary}_`);
    });

    return path.join(this.piperVoicesDir, byPrimary || models[0]!);
  }

  private runPiper(
    text: string,
    language: string | undefined,
    models: Array<string>,
  ): Promise<Int16Array> {
    const modelPath: string = this.pickPiperModel(language, models);
    const tmpFile: string = path.join(
      os.tmpdir(),
      `oneuptime-piper-${Date.now()}-${Math.random().toString(16).slice(2)}.wav`,
    );

    return new Promise(
      (resolve: (pcm: Int16Array) => void, reject: (err: Error) => void) => {
        const proc: ReturnType<typeof spawn> = spawn(
          this.piperBinary,
          ["--model", modelPath, "--output_file", tmpFile],
          { stdio: ["pipe", "ignore", "pipe"] },
        );

        let stderr: string = "";
        proc.stderr?.on("data", (chunk: Buffer) => {
          stderr += chunk.toString("utf8");
        });

        proc.on("error", (err: Error) => {
          fs.rmSync(tmpFile, { force: true });
          reject(err);
        });

        proc.on("close", (code: number | null) => {
          try {
            if (code !== 0 || !fs.existsSync(tmpFile)) {
              reject(
                new Error(`Piper exited with code ${String(code)}: ${stderr}`),
              );
              return;
            }
            const wav: Buffer = fs.readFileSync(tmpFile);
            resolve(parseWavToPcm16Mono8k(wav));
          } catch (err: unknown) {
            reject(err instanceof Error ? err : new Error(String(err)));
          } finally {
            fs.rmSync(tmpFile, { force: true });
          }
        });

        proc.stdin?.end(`${text}\n`);
      },
    );
  }

  private runEspeak(
    text: string,
    language: string | undefined,
  ): Promise<Int16Array> {
    const cleanLang: string =
      language && SAFE_LANG_PATTERN.test(language.trim())
        ? language.trim().toLowerCase().split(/[-_]/)[0]!
        : "en";
    const tmpFile: string = path.join(
      os.tmpdir(),
      `oneuptime-espeak-${Date.now()}-${Math.random().toString(16).slice(2)}.wav`,
    );

    return new Promise(
      (resolve: (pcm: Int16Array) => void, reject: (err: Error) => void) => {
        execFile(
          this.espeakBinary,
          ["-v", cleanLang, "-s", "150", "-w", tmpFile, "--", text],
          { timeout: 15_000 },
          (err: Error | null) => {
            try {
              if (err || !fs.existsSync(tmpFile)) {
                reject(err || new Error("eSpeak-NG produced no WAV file."));
                return;
              }
              const wav: Buffer = fs.readFileSync(tmpFile);
              resolve(parseWavToPcm16Mono8k(wav));
            } catch (readErr: unknown) {
              reject(
                readErr instanceof Error ? readErr : new Error(String(readErr)),
              );
            } finally {
              fs.rmSync(tmpFile, { force: true });
            }
          },
        );
      },
    );
  }
}
