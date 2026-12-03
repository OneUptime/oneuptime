import {
  AvailablePhoneNumber,
  DialOptions,
  DialStatusData,
  ICallProvider,
  IncomingCallData,
  OwnedPhoneNumber,
  PurchasedPhoneNumber,
  SearchNumberOptions,
  WebhookRequest,
} from "Common/Types/Call/CallProvider";
import { CallRequestMessage, GatherInput, Say } from "Common/Types/Call/CallRequest";
import FreeSwitchConfig from "Common/Types/CallAndSMS/FreeSwitchConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import logger from "Common/Server/Utils/Logger";
import net from "net";
import http from "http";
import https from "https";
import fs from "fs";
import crypto from "crypto";
import { exec } from "child_process";
import { promisify } from "util";

function pcmToWav(
  pcm: Buffer,
  sampleRate: number,
  channels: number,
  bitDepth: number,
): Buffer {
  const byteRate: number = (sampleRate * channels * bitDepth) / 8;
  const blockAlign: number = (channels * bitDepth) / 8;
  const header: Buffer = Buffer.alloc(44);
  header.write("RIFF", 0);
  header.writeUInt32LE(36 + pcm.length, 4);
  header.write("WAVE", 8);
  header.write("fmt ", 12);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20);
  header.writeUInt16LE(channels, 22);
  header.writeUInt32LE(sampleRate, 24);
  header.writeUInt32LE(byteRate, 28);
  header.writeUInt16LE(blockAlign, 32);
  header.writeUInt16LE(bitDepth, 34);
  header.write("data", 36);
  header.writeUInt32LE(pcm.length, 40);
  return Buffer.concat([header, pcm]);
}

export default class FreeSwitchCallProvider implements ICallProvider {
  private config: FreeSwitchConfig;

  public constructor(config: FreeSwitchConfig) {
    this.config = config;
  }

  public async searchAvailableNumbers(
    _options: SearchNumberOptions,
  ): Promise<AvailablePhoneNumber[]> {
    throw new BadDataException(
      "Phone number search is not available for FreeSwitch. Use a SIP trunk provider for number provisioning.",
    );
  }

  public async listOwnedNumbers(): Promise<OwnedPhoneNumber[]> {
    return [
      {
        phoneNumberId: "sip-trunk",
        phoneNumber: this.config.gatewayAddress || "sip:trunk",
        friendlyName: "SIP Trunk",
      },
    ];
  }

  public async purchaseNumber(
    _phoneNumber: string,
    _webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    throw new BadDataException(
      "Number purchasing is not available for FreeSwitch. Use a SIP trunk provider.",
    );
  }

  public async assignExistingNumber(
    _phoneNumberId: string,
    _webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    return {
      phoneNumberId: _phoneNumberId,
      phoneNumber: _phoneNumberId,
    };
  }

  public async releaseNumber(_phoneNumberId: string): Promise<void> {
    // no-op for SIP
  }

  public async updateWebhookUrl(
    _phoneNumberId: string,
    _webhookUrl: string,
  ): Promise<void> {
    // no-op for SIP
  }

  public generateGreetingResponse(message: string): string {
    return `say:${message}`;
  }

  public generateDialResponse(options: DialOptions): string {
    return `dial:${options.toPhoneNumber},timeout:${options.timeoutSeconds}`;
  }

  public generateHangupResponse(message?: string): string {
    if (message) {
      return `say:${message},hangup`;
    }
    return "hangup";
  }

  public generateEscalationResponse(
    message: string,
    nextDialOptions: DialOptions,
  ): string {
    return `say:${message},dial:${nextDialOptions.toPhoneNumber},timeout:${nextDialOptions.timeoutSeconds}`;
  }

  public parseIncomingCallWebhook(request: WebhookRequest): IncomingCallData {
    const body: Record<string, unknown> = request.body as Record<
      string,
      unknown
    >;
    const callerId: string = (body["Caller-Caller-ID-Number"] as string) || "";
    return {
      callId: (body["Caller-Unique-ID"] as string) || "",
      callerPhoneNumber: callerId,
      calledPhoneNumber: (body["Caller-Destination-Number"] as string) || "",
    };
  }

  public parseDialStatusWebhook(request: WebhookRequest): DialStatusData {
    const body: Record<string, unknown> = request.body as Record<
      string,
      unknown
    >;
    const status: string = (body["Call-Result"] as string) || "failed";
    return {
      callId: (body["Call-Unique-ID"] as string) || "",
      dialStatus: status as DialStatusData["dialStatus"],
    };
  }

  public validateWebhookSignature(
    _request: WebhookRequest,
    _signature: string,
  ): boolean {
    return true;
  }

  private async generateElevenLabsAudio(
    message: string,
    audioPath: string,
  ): Promise<boolean> {
    const apiKey: string = process.env["ELEVENLABS_API_KEY"] || "";
    const voiceId: string =
      process.env["ELEVENLABS_VOICE_ID"] || "21m00Tcm4TlvDq8ikWAM";

    if (!apiKey) {
      return false;
    }

    return new Promise<boolean>((resolve) => {
      const body: string = JSON.stringify({
        text: message,
        model_id: "eleven_multilingual_v2",
      });

      const req: http.ClientRequest = https.request(
        {
          hostname: "api.elevenlabs.io",
          path: `/v1/text-to-speech/${voiceId}?output_format=pcm_8000`,
          method: "POST",
          headers: {
            "xi-api-key": apiKey,
            "Content-Type": "application/json",
            "Content-Length": Buffer.byteLength(body),
          },
          timeout: 20000,
        },
        (res: http.IncomingMessage) => {
          if (res.statusCode !== 200) {
            logger.error(`ElevenLabs TTS HTTP ${res.statusCode}`, {
              service: "notification",
            });
            res.resume();
            resolve(false);
            return;
          }

          const chunks: Uint8Array[] = [];
          res.on("data", (chunk: Uint8Array) => chunks.push(chunk));
          res.on("end", () => {
            try {
              const pcm: Buffer = Buffer.concat(chunks);
              // Wrap raw PCM (8000 Hz, 16-bit, mono) in a WAV header — native telephony rate
              const wav: Buffer = pcmToWav(pcm, 8000, 1, 16);
              fs.writeFileSync(audioPath, new Uint8Array(wav));
              logger.debug(`ElevenLabs TTS audio saved to ${audioPath}`, {
                service: "notification",
              });
              resolve(true);
            } catch {
              resolve(false);
            }
          });
        },
      );

      req.on("error", (err: Error) => {
        logger.error("ElevenLabs TTS request error", {
          service: "notification",
          error: err.message,
        });
        resolve(false);
      });
      req.on("timeout", () => {
        logger.error("ElevenLabs TTS request timeout", {
          service: "notification",
        });
        req.destroy();
        resolve(false);
      });
      req.write(body);
      req.end();
    });
  }

  private async generateTtsAudio(message: string): Promise<string | null> {
    const piperHost: string = this.config.piperHost || "oneuptime-piper-tts";
    const piperPort: number = this.config.piperPort || 5002;
    const audioDir: string = "/tmp/oneuptime_audio";
    const msgHash: string = crypto.createHash("md5").update(message).digest("hex");
    const cachedPath: string = `${audioDir}/cache_${msgHash}.wav`;
    const audioPath: string = `${audioDir}/call_${Date.now()}.wav`;

    try {
      fs.mkdirSync(audioDir, { recursive: true });
    } catch {
      // ignore
    }

    // Return cached audio if available
    if (fs.existsSync(cachedPath) && fs.statSync(cachedPath).size > 0) {
      logger.debug(`TTS cache hit for message hash ${msgHash}`, {
        service: "notification",
      });
      return cachedPath;
    }

    // Try ElevenLabs TTS first (external API, no local resources)
    if (await this.generateElevenLabsAudio(message, cachedPath)) {
      return cachedPath;
    }

    logger.debug("ElevenLabs TTS unavailable, trying Piper", {
      service: "notification",
    });

    // Try Piper TTS
    try {
      const audio: Buffer = await new Promise<Buffer>((resolve, reject) => {
        const postData: string = JSON.stringify({ text: message });
        const req: http.ClientRequest = http.request(
          {
            hostname: piperHost,
            port: piperPort,
            path: "/api/tts",
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              "Content-Length": Buffer.byteLength(postData),
            },
            timeout: 15000,
          },
          (res: http.IncomingMessage) => {
            const chunks: Uint8Array[] = [];
            res.on("data", (chunk: Uint8Array) => chunks.push(chunk));
            res.on("end", () => {
              if (res.statusCode === 200) {
                resolve(Buffer.concat(chunks));
              } else {
                reject(new Error(`Piper HTTP ${res.statusCode}`));
              }
            });
          },
        );
        req.on("error", (err: Error) => reject(err));
        req.on("timeout", () => {
          req.destroy();
          reject(new Error("Piper request timeout"));
        });
        req.write(postData);
        req.end();
      });

      fs.writeFileSync(cachedPath, new Uint8Array(audio));
      logger.debug(`Piper TTS audio saved to ${cachedPath}`, {
        service: "notification",
      });
      return cachedPath;
    } catch (_piperErr) {
      logger.debug("Piper TTS unavailable, trying espeak fallback", {
        service: "notification",
      });
    }

    // Fallback: espeak
    try {
      const execAsync = promisify(exec);
      const ttsEngine: string = this.config.ttsEngine || "default";
      let voiceFlag: string = "";

      if (ttsEngine === "flite") {
        const voice: string = this.config.ttsVoice || "slt";
        voiceFlag = `-v ${voice}`;
      } else {
        // espeak with pt-BR voice
        voiceFlag = "-v pt";
      }

      const escaped: string = message.replace(/"/g, '\\"');
      await execAsync(`espeak ${voiceFlag} -w "${cachedPath}" "${escaped}"`, {
        timeout: 15000,
      });

      if (fs.existsSync(cachedPath)) {
        logger.debug(`espeak TTS audio saved to ${cachedPath}`, {
          service: "notification",
        });
        return cachedPath;
      }
    } catch (_espeakErr) {
      logger.error("espeak TTS failed", {
        error: (_espeakErr as Error).message,
        service: "notification",
      });
    }

    return null;
  }

  private async sendFsCli(command: string): Promise<string> {
    const host: string = this.config.eventSocketHost || "127.0.0.1";
    const port: number = this.config.eventSocketPort || 8021;
    const password: string = this.config.eventSocketPassword || "ClueCon";

    return new Promise<string>((resolve, reject) => {
      const client: net.Socket = new net.Socket();
      let buffer: string = "";
      let authReplyReceived: boolean = false;
      let commandResolved: boolean = false;

      const timeout: NodeJS.Timeout = setTimeout(() => {
        if (!commandResolved) {
          commandResolved = true;
          client.destroy();
          reject(
            new BadDataException(
              `FreeSwitch ESL command timed out: ${command}`,
            ),
          );
        }
      }, 120000); // 120s: enough for originate_timeout=60 + audio playback

      client.connect(port, host);

      client.on("data", (data: Buffer) => {
        buffer += data.toString();

        // Step 1: Wait for auth request, then send password
        if (
          !authReplyReceived &&
          buffer.includes("Content-Type: auth/request")
        ) {
          buffer = "";
          client.write(`auth ${password}\n\n`);
          return;
        }

        // Step 2: Auth reply received, now send the command
        if (
          !authReplyReceived &&
          buffer.includes("Content-Type: command/reply")
        ) {
          authReplyReceived = true;
          buffer = "";

          // Send the actual command
          client.write(`api ${command}\n\n`);
          return;
        }

        // Step 3: Command response received (api/response for regular api,
        // command/reply for bgapi)
        if (
          authReplyReceived &&
          !commandResolved &&
          (buffer.includes("Content-Type: api/response") ||
            buffer.includes("Content-Type: command/reply"))
        ) {
          commandResolved = true;
          clearTimeout(timeout);

          const bodyStart: number = buffer.indexOf("\n\n");
          let body: string = "";
          if (bodyStart !== -1) {
            body = buffer.substring(bodyStart + 2).trim();
          }

          client.end();
          resolve(body);
        }
      });

      client.on("error", (err: Error) => {
        if (!commandResolved) {
          commandResolved = true;
          clearTimeout(timeout);
          logger.error("FreeSwitch ESL error", {
            error: err.message,
            command,
            service: "notification",
          });
          reject(
            new BadDataException(`FreeSwitch command failed: ${err.message}`),
          );
        }
      });

      client.on("close", () => {
        if (!commandResolved) {
          commandResolved = true;
          clearTimeout(timeout);
          reject(
            new BadDataException(
              `FreeSwitch ESL connection closed before command completed: ${command}`,
            ),
          );
        }
      });
    });
  }

  private async sendCommand(command: string): Promise<string> {
    return this.sendFsCli(command);
  }

  private async ensureGatewayConfigured(): Promise<void> {
    const gatewayName: string | undefined = this.config.gatewayName;
    const sipHost: string | undefined = this.config.sipProviderHost;

    if (!gatewayName || !sipHost) {
      return;
    }

    const gwList: string = await this.sendCommand(`sofia status`);

    if (gwList.includes(gatewayName)) {
      return;
    }

    // Gateway not found in running config — trigger profile rescan
    // (gateways are configured via XML files mounted as volumes)
    await this.sendCommand(`sofia profile external rescan`);
  }

  private toE164(phone: string): string {
    if (!phone) {
      return phone;
    }

    let cleaned: string = phone.replace(/[^0-9+]/g, "");

    if (!cleaned.startsWith("+")) {
      cleaned = "+" + cleaned;
    }

    return cleaned;
  }

  private translateToPortuguese(text: string): string {
    return text
      .replace(/This is a call from OneUptime/gi, "Esta é uma ligação do OneUptime")
      .replace(/This is a message from OneUptime/gi, "Esta é uma mensagem do OneUptime")
      .replace(/A new incident has been created/gi, "Um novo incidente foi criado")
      .replace(/A new alert has been created/gi, "Um novo alerta foi criado")
      .replace(/To acknowledge this incident press 1/gi, "Para reconhecer este incidente pressione 1")
      .replace(/To acknowledge this alert press 1/gi, "Para reconhecer este alerta pressione 1")
      .replace(/You have acknowledged this (incident|alert)/gi, "Você reconheceu este $1")
      .replace(/You have not entered any input/gi, "Nenhuma entrada detectada")
      .replace(/Invalid input/gi, "Entrada inválida")
      .replace(/Good bye/gi, "Até logo")
      .replace(/Incident number/gi, "Incidente número")
      .replace(/Alert number/gi, "Alerta número")
      .replace(/You are now on-call for/gi, "Você está agora de plantão para")
      .replace(/You are no longer on-call for/gi, "Você não está mais de plantão para")
      .replace(/You are next on-call for/gi, "Você é o próximo de plantão para")
      .replace(/because your on-call roster on schedule/gi, "porque sua escala no agendamento")
      .replace(/just ended/gi, "acabou")
      .replace(/will start when the next handoff happens/gi, "vai começar na próxima troca")
      .replace(/To unsubscribe from this notification go to User Settings in OneUptime Dashboard/gi, "Para cancelar esta notificação vá em Configurações do Usuário no painel do OneUptime");
  }

  public async makeCall(
    to: string,
    from: string,
    message: string,
    timeoutSeconds: number,
    statusCallbackUrl: string,
    callRequest?: CallRequestMessage | undefined,
  ): Promise<void> {
    await this.ensureGatewayConfigured();

    const gatewayName: string | undefined = this.config.gatewayName;
    if (!gatewayName) {
      throw new BadDataException(
        "FreeSwitch gateway name is not configured. Set it in Admin Dashboard > Call Settings.",
      );
    }
    const callerId: string = this.toE164(
      this.config.defaultCallerId?.toString() || from,
    );
    const destination: string = this.toE164(to);
    const timeout: number = timeoutSeconds || 30;

    // Build the dialplan commands from callRequest if available
    let gatherInput: GatherInput | null = null;
    let sayMessages: string[] = [];

    if (callRequest && callRequest.data) {
      for (const item of callRequest.data) {
        if ((item as Say).sayMessage) {
          sayMessages.push(this.translateToPortuguese((item as Say).sayMessage));
        }
        if ((item as GatherInput).numDigits > 0) {
          gatherInput = item as GatherInput;
        }
      }
    }

    if (sayMessages.length === 0) {
      sayMessages = [this.translateToPortuguese(message)];
    }

    // Generate TTS for the main message
    const mainMessage: string = sayMessages.join(". ");
    const audioPath: string | null = await this.generateTtsAudio(mainMessage);

    // Generate TTS for gather intro if needed
    let gatherAudioPath: string | null = null;
    if (gatherInput) {
      const gatherText: string = this.translateToPortuguese(gatherInput.introMessage);
      gatherAudioPath = await this.generateTtsAudio(gatherText);
    }

    // Build originate command with inline dialplan
    let appString: string;

    if (gatherInput && gatherAudioPath) {
      // Play main message, then use read (play_and_get_digits) for DTMF
      const mainPlay: string = audioPath
        ? `playback(${audioPath})`
        : `speak(flite|slt|${mainMessage.replace(/'/g, "")})`;

      // read: min_digits, max_digits, tries, timeout_ms, terminators, file, variable, digit_timeout, regex
      const gatherPlay: string = gatherAudioPath;
      appString = `'${mainPlay},sleep(500),read(1 1 3 5000 # ${gatherPlay} input_digit 5000 .)'`;
    } else if (audioPath) {
      // Just play audio twice
      appString = `'&playback(${audioPath}),sleep(2000),playback(${audioPath}),sleep(5000)'`;
    } else {
      const escaped: string = mainMessage.replace(/'/g, "");
      appString = `'&speak(flite|slt|${escaped})'`;
    }

    let originateCmd: string;

    if (gatherInput) {
      // Pass args via channel variables — &lua(script args) does NOT forward args in inline originate
      const mainFile: string = audioPath || "";
      const gatherFile: string = gatherAudioPath || "";
      const callbackUrl: string = gatherInput.responseUrl ? gatherInput.responseUrl.toString() : "";
      const numDigits: number = gatherInput.numDigits;
      const timeoutSec: number = gatherInput.timeoutInSeconds || 10;
      originateCmd = `originate {origination_caller_id_number=${callerId},originate_timeout=${timeout},ignore_early_media=true,og_main_audio=${mainFile},og_gather_audio=${gatherFile},og_num_digits=${numDigits},og_timeout_sec=${timeoutSec},og_callback_url=${callbackUrl}}sofia/gateway/${gatewayName}/${destination} &lua(outbound_gather.lua)`;
    } else {
      originateCmd = `originate {origination_caller_id_number=${callerId},originate_timeout=${timeout},ignore_early_media=true}sofia/gateway/${gatewayName}/${destination} ${appString}`;
    }

    logger.debug(`FreeSwitch originate: ${originateCmd}`, {
      service: "notification",
    });

    await this.sendCommand(originateCmd);

    if (statusCallbackUrl) {
      await this.configureCallBack(
        undefined,
        statusCallbackUrl,
        timeoutSeconds,
      );
    }
  }

  private async configureCallBack(
    _sessionId: string | undefined,
    _statusCallbackUrl: string,
    _timeoutSeconds: number,
  ): Promise<void> {
    // Callback configured via SIP headers if needed
  }
}
