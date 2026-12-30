# 離線（氣隙）安裝

在沒有通往網際網路之路由的 Kubernetes 叢集上安裝 OneUptime，或使用 [Docker Compose](#docker-compose) 將它安裝在一台獨立的伺服器上。你要把某個版本的映像和它已簽署的 Helm chart 帶進隔離網路，讓 chart 指向你自己的登錄庫，並離線啟用 Enterprise Edition 授權。這些映像和 chart 與其他所有安裝使用的完全相同：沒有另外的離線隔離版。

:::cards
- [把版本帶進隔離網路](#把版本帶進隔離網路): 一個指令碼就能儲存每個映像和 chart，並將它們載入你的登錄庫。
- [從你的登錄庫安裝](#從你的登錄庫安裝): 讓 chart 指向內部的 values。
- [離線啟用 Enterprise Edition 授權](#離線啟用-enterprise-edition-授權): 一個已簽署的權杖，在安裝內部驗證。
- [仍會向外連線的項目](#仍會向外連線的項目): 剩下的每個連線，以及可以改用什麼。
- [Docker Compose](#docker-compose): 從離線套件或你自己的登錄庫安裝和更新單一伺服器。
:::

## 開始之前

- **一台連網的機器**，能連上網際網路，裝有 [Helm 3](https://helm.sh/docs/intro/install/)，以及用來複製映像的 `crane`、`skopeo` 或 `docker` 其中之一。
- **隔離網路內的一個登錄庫**，供你的叢集從中拉取映像；如果它要求認證資訊，還需要一個用於它的 Kubernetes 映像拉取 Secret。
- **隔離網路內的一台機器**，能連到該登錄庫，裝有相同的映像工具，以及用於叢集的 `helm` 和 `kubectl`。

## 把版本帶進隔離網路

:::steps
### 下載指令碼

在連網的機器上，下載每個 OneUptime（包括 OneUptime Cloud）都提供的指令碼：

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### 查看版本執行哪些映像

```bash
bash air-gap.sh images --version 14.0.102
```

它會下載該版本的 chart，並列出它執行的每個映像：OneUptime 自己的映像，以及 chart 部署的 PostgreSQL、ClickHouse 和 Valkey 映像。加上 `--values values.yaml`，你的 values 所開啟之元件（例如 PgBouncer、vLLM 或資料庫 operator）的映像也會一併列出；若是 Enterprise Edition，再加上 `--edition enterprise`。

### 檢查簽章

趁還能連到 Sigstore，確認每個映像和 chart 確實是 OneUptime 發布的那些：請參閱[供應鏈安全](/docs/self-hosted/supply-chain-security)。

### 儲存離線套件

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

它會寫出資料夾 `oneuptime-air-gap-14.0.102`：每個映像各存成一個檔案、附有簽章的 chart、在安裝執行後檢查安裝的 `diagnose.sh`，以及含有每個檔案總和檢查碼的 `SHA256SUMS`。它儲存的是 `linux/amd64` 映像；若是 Arm 叢集，請加上 `--platform linux/arm64`。

### 把資料夾帶進隔離網路

依照你的網路允許的方式，把整個資料夾複製到隔離網路中。到了另一端，其中的任何內容都不需要網際網路。

### 推送到你的登錄庫

在隔離網路內的機器上：

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

它會先依據 `SHA256SUMS` 檢查每個檔案，只要有一個不符就會停止，不推送任何內容。接著它以相同的名稱和標籤，把每個映像推送到你的登錄庫底下，並輸出讓 chart 指向該登錄庫的 values。如果 `crane` 或 `skopeo` 需要連到一個使用它們不信任之憑證的登錄庫，請加上 `--insecure`。
:::

## 從你的登錄庫安裝

這些 values 以一個設定 `global.imageRegistry` 把每個映像都改為從你的登錄庫取得，並關閉 OneUptime 自行建立的每個連線：

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| 設定 | 作用 |
| --- | --- |
| `global.imageRegistry` | 從你的登錄庫，以 `air-gap.sh push` 使用的名稱取得 OneUptime 的映像（包括 Runner 的映像，chart 的 kubectl Job 也會執行它），以及 PostgreSQL、ClickHouse、Valkey、PgBouncer 和 vLLM 映像。 |
| `image.tag` | 固定為你帶進來的版本。 |
| `imagePullSecrets` | 為 chart 執行的每個 Pod 提供你的登錄庫的拉取 Secret。 |
| `updateCheck.disabled` | 停止每天向 GitHub 的 API 檢查新版本和安全性公告。請參閱[更新與安全性檢查](/docs/self-hosted/update-checks)。 |
| `instanceCheckIn.disabled` | 停止每天向 `oneuptime.com` 報到，註冊表單也不再提供訂閱其版本電子郵件的選項。 |
| `dnsConfig.nameservers` | 移除探測器會退回使用的公用解析器，讓每次查詢都留在你自己的 DNS 上。 |
| `probes.one.internetAccessCheckEnabled` | 讓探測器不再向 `google.com` 等知名網站詢問自己是否仍能連到網際網路：它會照實回報每一次失敗的檢查。對於隔離網路內的[自訂探測器](/docs/probe/custom-probe)，請設定 `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`。 |
| `probes.one.allowPrivateNetworkMonitors`、`webhooks.allowPrivateNetwork` | 允許監測器和 Webhook 連到私有位址，而隔離網路內的每個位址都是私有位址。請參閱[私有網路存取](/docs/self-hosted/private-network-access)。 |

若是 Enterprise Edition，請在 `image` 底下加入 `type: enterprise-edition`。接著使用離線套件中的 chart 安裝：

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` 會讓名稱中已包含登錄庫的映像保持原樣，例如 CloudNativePG 的 `ghcr.io/cloudnative-pg/postgresql`。`air-gap.sh push` 會列出這些映像：請將指定每個映像的值（例如 `postgresOperator.cnpg.imageName`）設為它在你的登錄庫中的副本。chart 可以安裝的 operator（KEDA、CloudNativePG 和 Altinity 的 ClickHouse operator）會從它們自己的 values 取得登錄庫。

## 離線啟用 Enterprise Edition 授權

沒有對外路由的 Enterprise Edition 安裝，會以已簽署的授權權杖而不是授權金鑰來啟用。主管理員在 **Admin Dashboard > 設定 > 授權** 中讀取 **執行個體 ID**，OneUptime 再為該執行個體核發權杖。安裝會依據內建於該版本中的簽署金鑰驗證權杖，從不聯絡 OneUptime。請參閱[離線啟用](/docs/self-hosted/enterprise#離線啟用與網路隔離的安裝)。

## 升級

升級也走同樣的路徑。以 `air-gap.sh save --version` 儲存下一個版本的離線套件，把它帶進隔離網路並推送，變更 `image.tag`，然後在以新的 chart 執行 `helm upgrade` 之前，先在[升級](/docs/installation/upgrading)中閱讀該版本的說明。chart 會在你的叢集內部，以一個獨立的 Job 執行資料庫遷移。

## Docker Compose

以 [Docker Compose](/docs/installation/docker-compose) 執行 OneUptime 的伺服器，會用它自己的離線套件把每個版本帶進隔離網路：其中有它的 compose 檔案執行的每個映像（包括資料庫和備份的映像），以及 `npm start` 和 `npm run update` 所執行的該版本檔案。同一個指令碼會在連網的機器上儲存離線套件，並在伺服器上載入它。在連網的機器上，它需要 git 和一個映像工具，而不需要 Helm；伺服器需要的則是每個 Docker Compose 安裝都需要的：附有 Docker Compose 的 Docker、git 和 Node.js。

:::steps
### 儲存版本

在連網的機器上：

```bash
bash air-gap.sh save --compose --version 14.0.102
```

它會寫出資料夾 `oneuptime-air-gap-14.0.102`：每個映像各存成一個檔案、以只包含這一個版本的 git 儲存庫形式保存的該版本檔案，以及 `SHA256SUMS`。若是 Enterprise Edition，請加上 `--edition enterprise`；若是 Arm 伺服器，請加上 `--platform linux/arm64`。`--source` 會從你自己的 OneUptime 儲存庫副本而不是 GitHub 取得該版本的檔案。

### 把它帶到伺服器上

依照你的網路允許的方式，把整個資料夾複製到伺服器上。

### 安裝

在伺服器上：

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

它會先依據 `SHA256SUMS` 檢查每個檔案，只要有一個不符就會停止，不做任何變更。接著它以 compose 檔案執行每個映像時所用的名稱把映像載入 Docker，將該版本的檔案簽出到新資料夾 `oneuptime` 中，並寫出它的 `config.env`，其中 `APP_TAG` 設為該版本。在那裡設定 `HOST` 和下方的設定，然後啟動 OneUptime：`cd oneuptime && npm start`。
:::

`config.env` 中的這些設定會關閉 OneUptime 自行建立的每個連線，作用與上方 chart 的 values 相同：

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

剩下的連線就是[仍會向外連線的項目](#仍會向外連線的項目)中列出的那些。它們的設定也在 `config.env` 中：MCP 登入使用 `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true`，憑證撤銷檢查使用 `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false`，ClamAV 使用 `CLAMAV_PRIVATE_MIRROR`、`CLAMAV_DISABLE_FRESHCLAM=true` 或 `CLAMAV_HOST`。

### 從離線套件更新

以同樣的方式儲存下一個版本，把它的資料夾帶進隔離網路，然後在安裝的資料夾中執行：

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

在做任何變更之前，`npm run update` 會依據 `SHA256SUMS` 檢查離線套件的每個檔案，並確認離線套件包含的是此安裝執行的版別（Community Edition 或 Enterprise Edition），且適用於此伺服器的處理器。接著它從離線套件而不是 GitHub 取得該版本的檔案，並經過每次更新都會做的檢查：主要版本防護、備份和磁碟空間。它會在檔案移動之前把映像載入 Docker，略過 `docker compose pull`，將 `APP_TAG` 設為該版本並啟動它。請先在[升級](/docs/installation/upgrading)中閱讀該版本的說明，並且一次只升一個主要版本，每個主要版本各用一個離線套件。`npm run rollback` 以同樣的方式回復，使用的是它要回復到的那個版本的離線套件：`ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`。

當 `npm run update` 無法連到 GitHub 又沒有離線套件時，它會說明這一點以及如何從離線套件更新，且不做任何變更。

### 使用你自己的登錄庫

若要改為從隔離網路內的登錄庫拉取，請像處理 chart 時一樣，把離線套件推送到該登錄庫：

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

接著依照 `push` 輸出的形式，將 `config.env` 中的 `IMAGE_REGISTRY` 設為該登錄庫：

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

之後 Docker Compose 會以 Docker Hub 上的名稱從該登錄庫拉取每個映像，資料庫的映像也不例外，例如 `registry.example.com/oneuptime/app:14.0.102` 和 `registry.example.com/postgres:15`。`backup.sh`、`restore.sh` 和異地備份副本也從這裡取得它們的映像。帶有路徑的登錄庫（例如 `registry.example.com:5000/oneuptime`）也同樣可用。留空時，映像來自 Docker Hub。

該版本的檔案仍然透過它的離線套件帶進來：`ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` 會從離線套件取得這些檔案，並以你的登錄庫的名稱載入其中的映像，因此不會拉取任何內容。如果將隔離網路內的 OneUptime 儲存庫鏡像設為安裝的 `origin`，那麼在你把該版本推送到登錄庫之後，`npm run update` 會從該鏡像取得檔案，並從你的登錄庫拉取映像。

## 仍會向外連線的項目

使用上方的 values 後，OneUptime 不會自行建立任何連出你網路的連線。剩下的連線只有在有人設定或使用它們時才會向外連線：

| 連線 | 時機 | 在隔離網路內 |
| --- | --- | --- |
| 行動應用程式推播 | 有人在這台伺服器上登入 OneUptime 行動應用程式：推播會經由 OneUptime 位於 `oneuptime.com` 的推播中繼，或使用你自己權杖的 Expo。 | 改為透過電子郵件、Webhook 或你網路內的聊天伺服器呼叫人員。請參閱[推播通知](/docs/self-hosted/push-notifications)。 For air-gapped mobile alerting without APNs/FCM, you can also publish directly to an internal MQTT broker using Enterprise [Custom Notification Channels](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport). Pair it with the auditable, zero-GMS pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) for MDM-managed Android alerting. |
| DNS 監測器的 DNSSEC 檢查 | 沒有設定自己 DNS 伺服器的 DNS 監測器，會向 `8.8.8.8` 檢查 DNSSEC。 | 為每個 DNS 監測器設定你自己的 DNS 伺服器。 |
| 網域監測器 | 它們會從透過 IANA 找到的各註冊管理機構 RDAP 伺服器讀取註冊資料。 | 不使用網域監測器。 |
| 憑證撤銷檢查 | 對於 `https` 位址的監測器，探測器會依憑證中載明的位址，詢問其簽發者是否已撤銷該憑證。 | 對於你自己的憑證授權單位簽發的憑證，請保持開啟：它會在隔離網路內回應。對於公開授權單位簽發的憑證，請設定 `probes.one.certificateRevocationCheckEnabled: false`：否則探測器會為每個無法連到的簽發者等待幾秒。 |
| MCP 登入 | 以位址指明其中繼資料的 MCP 用戶端，會從該位址讀取中繼資料。 | 設定 `mcpOAuth.disableClientIdMetadataDocuments: true`。 |
| 憑證 | 當你開啟 `ssl.provision` 時，安裝會為它自己的位址向 Let's Encrypt 申請憑證；對於沒有上傳憑證的狀態頁面自有網域，也會如此。 | 以你自己的憑證為它自己的位址提供服務，憑證來自 `ssl.certificate.existingSecret`（請參閱[使用你自己的憑證](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)），並為每個狀態頁面的網域上傳憑證。 若要在不停用 TLS 驗證的情況下讓 OneUptime、ClickHouse S3/Ceph/MinIO 備份與冷分層以及 SIP Voice Gateway 信任內部 PKI CA，請在 Helm 中設定 `ssl.trustedCaBundle` 或在 Docker Compose 中設定 `TRUSTED_CA_CERTIFICATES_FILE`。 |
| 惡意軟體掃描 | 開啟 `clamav.enabled` 後，chart 的 ClamAV 會在啟動時從 `database.clamav.net` 下載病毒碼，並保持其更新。 | Point `clamav.privateMirror` at an internal CVD signature mirror (with `ssl.trustedCaBundle` for internal-CA HTTPS mirrors), set `clamav.disableFreshclam: true` with preloaded signatures in `clamav.existingSignaturesPvc`, or run a ClamAV daemon of your own and set `clamav.host` to its address. On Docker Compose, set `CLAMAV_PRIVATE_MIRROR` or `CLAMAV_DISABLE_FRESHCLAM=true`. |
| 整合 | 電子郵件、簡訊和電話、Slack 和 Microsoft Teams、託管的 AI 模型：每一項都只在你設定之後才會連線。 | 使用你自己的郵件伺服器、[簡訊與電話閘道](/docs/self-hosted/sms-and-call-gateway)以及[你自己執行的模型](/docs/ai/llm-provider)。 |

[從你的網路向外的連線](/docs/self-hosted/architecture#從你的網路向外的連線)列出了自架安裝建立的每個連線，以及各自對應的頁面。

## 疑難排解

:::details push 因「does not match SHA256SUMS」而停止
某個檔案在傳輸途中有所變更。請重新複製該資料夾；在每個檔案都相符之前，`push` 不會推送任何內容。`load` 和 `npm run update` 也會以同樣的方式停止，而且是在載入任何映像或變更任何檔案之前。
:::

:::details Pod 一直停在 ImagePullBackOff
確認 `imagePullSecrets` 指定的 Secret 存在於該發行的命名空間中，以及 `kubectl describe pod` 顯示的映像位於你的登錄庫底下。仍然指向其他登錄庫的映像，就是 `global.imageRegistry` 保持原樣的那種：請參閱[從你的登錄庫安裝](#從你的登錄庫安裝)下方的說明。
:::

:::details 還有其他地方無法運作
在 `kubectl` 能連到叢集的電腦上執行離線套件中的 `diagnose.sh`：`bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`。它會檢查 Pod、資料庫和使用者開啟的位址，並說明要修正什麼。請參閱 [檢查你的安裝](/docs/installation/kubernetes#檢查你的安裝)。
:::

## 後續步驟

:::cards
- [供應鏈安全](/docs/self-hosted/supply-chain-security): 在每個映像和 chart 進入隔離網路之前檢查它們。
- [強化指南](/docs/self-hosted/hardening): 為受監管的網路強化安裝。
- [NIST SP 800-53 控制項對應](/docs/self-hosted/nist-800-53): OneUptime 涵蓋哪些，以及哪些仍由你負責。
- [企業版](/docs/self-hosted/enterprise): 各版別、授權和離線啟用。
:::
