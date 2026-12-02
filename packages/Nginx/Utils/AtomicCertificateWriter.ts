import LocalFile from "Common/Server/Utils/LocalFile";

export const CERTIFICATE_FILE_MODE: number = 0o644;
export const PRIVATE_KEY_FILE_MODE: number = 0o600;
export const NGINX_WORKER_USER: string = "nginx";

export default class AtomicCertificateWriter {
  public static async writeFile(data: {
    filePath: string;
    content: string;
    isPrivateKey: boolean;
    ownerUser?: string | undefined;
  }): Promise<void> {
    await LocalFile.write(data.filePath, data.content, {
      atomic: true,
      mode: data.isPrivateKey ? PRIVATE_KEY_FILE_MODE : CERTIFICATE_FILE_MODE,
      ownerUser: data.isPrivateKey
        ? data.ownerUser ?? NGINX_WORKER_USER
        : undefined,
    });
  }

  public static async writeFileIfChanged(data: {
    filePath: string;
    content: string;
    isPrivateKey: boolean;
    ownerUser?: string | undefined;
  }): Promise<boolean> {
    try {
      const existing: string = await LocalFile.read(data.filePath);
      if (existing === data.content) {
        if (data.isPrivateKey) {
          await LocalFile.ensurePermissions(data.filePath, {
            mode: PRIVATE_KEY_FILE_MODE,
            ownerUser: data.ownerUser ?? NGINX_WORKER_USER,
          });
        }
        return false;
      }
    } catch {
      // File does not exist yet or could not be read; write fresh below.
    }

    await AtomicCertificateWriter.writeFile(data);
    return true;
  }
}
