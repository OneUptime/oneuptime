export interface AndroidManifestApplication {
  $?: Record<string, string>;
}

export interface AndroidManifestDocument {
  manifest: {
    application?: Array<AndroidManifestApplication>;
  };
}

export const DATA_EXTRACTION_RULES_XML: string;

export function withBackupDisabledInManifest(
  androidManifest: AndroidManifestDocument,
): AndroidManifestDocument;

declare function withBackupDisabled<T>(config: T): T;

export default withBackupDisabled;
