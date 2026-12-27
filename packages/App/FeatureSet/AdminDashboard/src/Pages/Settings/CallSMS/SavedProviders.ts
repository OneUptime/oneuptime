import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { useCallback, useEffect, useState } from "react";

/*
 * What is saved of the providers of the server's SMS and calls, without
 * their secrets: read once for the two cards of Settings > Call and SMS that
 * name them, and again after a save on either, so that they never name two.
 */
export interface UseSavedProvidersResult {
  // null until it was read.
  config: GlobalConfig | null;
  // Why it could not be read, or read again.
  error: string;
  reload: () => Promise<void>;
}

const useSavedProviders: () => UseSavedProvidersResult =
  (): UseSavedProvidersResult => {
    const [config, setConfig] = useState<GlobalConfig | null>(null);
    const [error, setError] = useState<string>("");

    const reload: () => Promise<void> = useCallback(async (): Promise<void> => {
      setError("");

      try {
        const item: GlobalConfig | null = await ModelAPI.getItem<GlobalConfig>({
          modelType: GlobalConfig,
          id: ObjectID.getZeroObjectID(),
          select: {
            _id: true,
            callAndSmsProvider: true,
            callAndSmsGatewayUrl: true,
            smsProvider: true,
            callProvider: true,
            smsProviderConfig: true,
            callProviderConfig: true,
          },
        });

        setConfig(item || new GlobalConfig());
      } catch (err: unknown) {
        setError(API.getFriendlyMessage(err));
      }
    }, []);

    useEffect(() => {
      void reload();
    }, [reload]);

    return { config, error, reload };
  };

export default useSavedProviders;
