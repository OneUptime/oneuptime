import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import { ResolvedCallAndSmsProviderConfig } from "../../Types/CallAndSMS/CallAndSmsProviderConfig";
import ServerCallAndSmsEnvironment, {
  ServerCallAndSmsEnvironmentReading,
  ServerChannelProviderEnvReading,
} from "../../Types/CallAndSMS/ServerCallAndSmsEnvironment";

export function getServerCallAndSmsEnvironment(): ServerCallAndSmsEnvironmentReading {
  return ServerCallAndSmsEnvironment.read(process.env);
}

export function getServerChannelEnvironmentReading(
  kind: TwilioMessageKind,
): ServerChannelProviderEnvReading {
  return ServerCallAndSmsEnvironment.readChannel(process.env, kind);
}

export function getServerChannelProviderFromEnvironment(
  kind: TwilioMessageKind,
): ResolvedCallAndSmsProviderConfig | null {
  const reading: ServerChannelProviderEnvReading =
    ServerCallAndSmsEnvironment.readChannel(process.env, kind);

  if (!reading.isSet) {
    return null;
  }

  return reading.resolved;
}
