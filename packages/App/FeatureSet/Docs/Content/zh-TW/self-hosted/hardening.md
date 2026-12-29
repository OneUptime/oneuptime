# 強化指南

為受監管或離線隔離的網路強化自行託管的 OneUptime：以容器所需的最小權限執行它們，讓流量留在你的邊界之內，並開啟安全審查要求的控制措施。每一節都會指出達成它的設定。

OneUptime 沒有 DISA STIG。本指南遵循 STIG 和 SRG 審查通常對 Kubernetes 上的應用程式提出的要求，並指出哪些要求由你的平台而不是 OneUptime 滿足。你的授權需要什麼，由你的評估人員決定。

:::cards
- [最小權限](#以最小權限執行容器): 每個容器能做什麼，以及哪些容器能做得更多及其原因。
- [網路](#讓流量留在你的邊界之內): 不自行向外連線，以及網路原則。
- [身分](#控制誰可以登入): 所有人使用單一登入、雙重驗證、工作階段限制。
- [FIPS 140](#加密與-fips-140): OneUptime 的映像使用什麼，以及經過驗證的模組應放在哪裡。
:::

## 以最小權限執行容器

Helm chart 只給每個容器它所需要的權限，您不必進行任何設定。OneUptime 的服務以 UID 1000 執行，輸入閘道以 nginx 自己的使用者執行，探測器以 UID 65532 執行。它們都不以 root 執行，執行時不會取得更多權限，也不持有 Kubernetes API 的權杖。它們在 `RuntimeDefault` seccomp 設定檔下執行，而且無法寫入自己的根檔案系統。

有些容器刻意保留更多權限：

| 容器 | 保留的權限 | 原因 |
| --- | --- | --- |
| PostgreSQL 和 ClickHouse | 以 root 啟動，然後切換到自己的使用者。 | 為了把安裝中既有的資料交給該使用者。 |
| 探測器 | `NET_RAW` 和 `NET_BIND_SERVICE` 能力 | 為了傳送 ping，以及在 1024 以下的連接埠上接收資料。 |
| 全域 Runner | 切換使用者的權限 | 為了讓每個步驟以各自的使用者執行。 |

如果還要拿走這些權限（強制執行 Pod Security `restricted` 的命名空間就有此要求），只需設定一個值。此時每個步驟都以 Runner 自己的使用者執行：

```yaml title="values.yaml"
platform:
  preset: restricted
```

在 OpenShift 上設定 `openshift`，在 GKE Autopilot 上設定 `gke-autopilot`。[每個容器能做什麼](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)列出了每個容器及其使用者。您在某個服務自己的 `podSecurityContext` 或 `containerSecurityContext` 中設定的值，優先於 chart 的值。

chart 刻意不設定 CPU 限制。達到限制的容器會在每十分之一秒的剩餘時間內被暫停，即使節點閒置也是如此，它正在回應的所有請求都要等待。如果您的某項原則要求限制，請設定 `<service>.resources.limits.cpu`。

## 讓流量留在你的邊界之內

- **不自行向外連線。** 使用[離線（氣隙）安裝](/docs/installation/air-gapped#從你的登錄庫安裝)中的 values 後，在有人設定整合之前，OneUptime 不會建立任何連出你網路的連線。[從你的網路向外的連線](/docs/self-hosted/architecture#從你的網路向外的連線)列出了每一個連線。
- **網路原則。** chart 不會建立任何 `NetworkPolicy`。請自己撰寫：只允許流量進入輸入閘道，允許各服務互相連線以及連到資料庫和你的 DNS，並拒絕其他所有輸出流量。然後為你設定的每個整合放行輸出流量，例如你的郵件伺服器。
- **私有位址。** 決定監測器、Webhook 和工作流程可以連到你網路內的哪些位址。請參閱[私有網路存取](/docs/self-hosted/private-network-access)。
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## 加密傳輸中的流量

- 在你的負載平衡器或 Ingress 上，以來自你自己的憑證授權單位的憑證終止安裝位址的 TLS。只有在你開啟 `ssl.provision` 時，安裝才會向 Let's Encrypt 申請憑證。
- 保持 `ssl.skipVerification` 關閉。它會關閉安裝發出的每個呼叫的憑證檢查；請改用 `ssl.trustedCaBundle` 信任你的內部憑證授權單位。請參閱[信任你自己的憑證授權單位](/docs/self-hosted/private-network-access#信任你自己的憑證授權單位)。
- 為每個使用自有網域的狀態頁面上傳憑證：沒有憑證時，安裝會向 Let's Encrypt 申請。請參閱[狀態頁面憑證](/docs/status-pages/branding-and-domains#ssl-憑證)。

## 應付大量訪客

狀態頁面在出狀況時湧入的訪客最多，而這時應用程式也最忙碌。輸入閘道會替應用程式分擔這些負載：

- **狀態頁面微快取。** 對於向所有人開放的狀態頁面，閘道會在應用程式允許的秒數內保存應用程式的回應，由自己回應接下來的訪客，並在應用程式重新啟動或出錯時繼續提供它。對於私人頁面、受密碼或單一登入保護的頁面、設有 IP 允許清單的頁面，以及帶有 `Authorization` 標頭的請求，它不會保存任何內容。唯一的例外是頁面的內嵌狀態徽章，任何擁有其連結的人都可以查看：你關閉的徽章，或重新產生了權杖的徽章，仍會在舊連結上顯示最多 3 分鐘。它預設為開啟：在 `config.env` 中設定 `NGINX_STATUS_PAGE_PROXY_CACHE=false`，或在 Helm chart 中設定 `nginx.statusPageProxyCache.enabled: false`，即可關閉它。
- **頁面本身的檔案。** 閘道也會保存 OneUptime 頁面中名稱隨內容改變的指令碼、樣式表和字型，應用程式允許任何人把它們保存一年，因此大量訪客的首次造訪會從閘道載入它們，即使應用程式正在重新啟動也一樣。
- **依訪客位址的速率限制。** `config.env` 中的 `NGINX_EDGE_RATE_LIMIT=true`，或 Helm chart 中的 `nginx.edgeRateLimit.enabled: true`，會把每個訪客位址在公開狀態頁面和儀表板 API 上的請求限制為每秒 60 個，另允許一次多出 120 個，超過後回應 `429`。`NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` 和 `NGINX_EDGE_RATE_LIMIT_BURST`，或 `requestsPerSecond` 和 `burst`，可以變更這些數字。只在閘道能看到每個訪客自己的位址時才開啟它：在隱藏該位址的 Proxy 或負載平衡器後方，所有訪客會共用同一個限制。請參閱[訪客位址](/docs/installation/docker-compose#訪客位址)，以及 Helm chart 中的 `nginx.service.externalTrafficPolicy`。

## 控制誰可以登入

- **單一登入。** 在每個版別中，都可以透過你的身分提供者以 SAML 或 OpenID Connect 讓人員登入：請參閱 [SSO](/docs/identity/sso)，以及一次套用到所有專案的[全域 SSO](/docs/identity/global-sso)。接受 PIV 或 CAC 認證資訊的身分提供者，會以這種方式把它們帶到 OneUptime。
- **強制使用。** 在 **Admin Dashboard > 設定 > 單一登入** 中為整個伺服器開啟 **登入時要求使用 SSO**：此後每個專案都會要求主管理員以外的所有人使用 SSO，登入頁面也只提供 SSO。
- **登入連結。** 登入頁面會提供以電子郵件寄送連結給使用者，不需密碼即可登入；雙重驗證仍然適用。在 **Admin Dashboard > 設定 > 驗證** 中關閉 **允許使用電子郵件連結登入**，即可將其從頁面上移除，並讓已寄出的連結失效。請參閱 [使用電子郵件連結登入](/docs/introduction/your-account#使用電子郵件連結登入)。
- **雙重驗證。** 以密碼登入的人可以新增驗證器應用程式或安全金鑰作為第二個驗證因素。
- **主管理員的雙重驗證。** 在 **Admin Dashboard > 設定 > 驗證** 中開啟 **要求每位主管理員使用雙重驗證** 後，每位用密碼或電子郵件中的連結登入的主管理員也要完成第二步，之後才成為主管理員的人也一樣。開啟時，沒有第二個驗證因素的主管理員會被登出（開啟它的工作階段除外），他們每個人會在下次登入時設定驗證器應用程式或安全金鑰。開啟期間，任何主管理員都不能關閉自己的雙重驗證。帳戶由單一登入建立的主管理員不列入：他們的身分提供者會要求第二個驗證因素。只有用電子郵件中的連結登入時，他們才也要完成第二步。
- **帳戶。** 透過 [SCIM](/docs/identity/scim)（Enterprise Edition）從你的身分提供者建立和移除帳戶，這樣離開的人會在其帳戶被移除時失去存取權。
- **邀請建議。** 當人們輸入要邀請的地址時，OneUptime 會建議他們自己專案中的人員，而只向主管理員提供伺服器上的每個帳戶。如果伺服器託管多個組織，請在 **Admin Dashboard > 設定 > 驗證** 中保持 **建議此伺服器上的所有帳戶** 關閉：開啟後，任何可以邀請人員加入專案的人，都能看到伺服器上每個帳戶的名稱和電子郵件。
- **無需邀請即可加入。** 被新增至團隊的人要先接受邀請。如果伺服器託管多個組織，請在 **Admin Dashboard > 設定 > 驗證** 中保持 **無需邀請即可將人員新增至團隊** 關閉：開啟後，任何可以把人新增至團隊的人，都能把伺服器上的任意帳戶拉進自己的專案，而無需詢問帳戶的主人。請參閱 [無需邀請即可新增人員](/docs/permissions/inviting-people#無需邀請即可新增人員)。
- **工作階段。** 使用[工作階段長度](/docs/self-hosted/session-length)（Enterprise Edition）限制一次登入能持續多久，以及它可以閒置多久。
- **最小權限。** 只給每個人、團隊和 API 金鑰它所需要的權限，並為每個 API 金鑰設定到期日。請參閱[權限](/docs/permissions/index)。

### 讓主管理員重新登入

遺失第二步或密碼的主管理員，可以請另一位主管理員為其重設。如果只有一位主管理員，在 OneUptime 執行的地方執行一個命令，就能讓其重新登入：

:::tabs
@tab Docker Compose
在安裝 OneUptime 的資料夾中：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

該命令會移除該帳戶的驗證器應用程式、通行密鑰、安全金鑰和備用代碼，結束其工作階段，並輸出一個用來選擇新密碼的連結。連結在一天內有效，只能使用一次，任何拿到它的人都能使用。如果之前需要第二步，之後仍然需要：該帳戶會在下次登入時設定新的第二步。該命令只對主管理員有效，並會記錄在其專案的 [稽核日誌](/docs/configuration/audit-logs)（Enterprise Edition）中。

在獨立快速開始上，執行 `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`。

## 記錄發生的事

- 在每個專案中開啟[稽核日誌](/docs/configuration/audit-logs)（Enterprise Edition）。每個項目都會記錄誰執行了動作、對哪個資源做了什麼，以及所做的變更；沒有人能編輯或刪除項目，項目會保留 7 到 180 天。
- 在項目被記錄時就把它們傳送到你的 SIEM、syslog 接收器或儲存空間，以便保留更久：請參閱[稽核日誌匯出](/docs/configuration/audit-log-export)。
- Kubernetes 稽核日誌，以及你的負載平衡器和節點的日誌，由你的平台提供。

## 將密鑰保存在你的密鑰儲存庫中

透過 chart 的 `existingSecret` 值和 `externalSecrets`，以你建立的 Kubernetes Secret 形式把 chart 所需的密碼和金鑰交給它，而不是寫在 `values.yaml` 中。[密鑰](/docs/self-hosted/secrets)列出了每一項、變更它會破壞什麼，以及如何輪替它。輪替 `encryptionSecret` 時只能使用該頁說明的輪替 Job：只換上一個新值，會使每個已儲存的認證資訊都無法讀取。請把 `ENCRYPTION_SECRET` 的副本和你的備份放在一起：在沒有它的情況下還原的備份，會把其中的每個認證資訊都讀成空值。

### 從檔案讀取密鑰

以下每個設定都可以改為來自檔案。把 `NAME_FILE` 設為檔案的路徑，例如 `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`，OneUptime 就會從該檔案讀取 `NAME`，並去掉其前後的空格和換行：

- `ENCRYPTION_SECRET`、`ENCRYPTION_SECRET_PREVIOUS`、`ONEUPTIME_SECRET` 和 `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`，以及 Valkey 的密碼：`VALKEY_PASSWORD` 和 `VALKEY_SENTINEL_PASSWORD`
- 伺服器的電子郵件密鑰：`GLOBAL_EMAIL_SMTP_PASSWORD`、`GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`、`GLOBAL_EMAIL_SENDGRID_API_KEY`、`GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`、`GLOBAL_EMAIL_MAILGUN_API_KEY`、`GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` 和 `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`、`VAPID_PRIVATE_KEY` 和 `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`，與以前一樣

當 `NAME` 和 `NAME_FILE` 都已設定時，以檔案為準。OneUptime 啟動時，它的日誌會列出它從檔案讀取的每個設定，並在 `NAME` 持有另一個值時指出這一點。它從不在日誌中記錄檔案的內容。遇到無法讀取的檔案或空檔案時，它會停止，日誌會指出該設定和該檔案。

### Docker Compose

`config.env` 保存著 Docker Compose 安裝的每個密碼和金鑰，因此只應由它的擁有者讀取：

- `npm start` 和安裝程式建立的 `config.env` 只有其擁有者能讀寫（模式 `600`）。對於你自己從 `config.example.env` 複製而來的 `config.env`，`npm start` 也會在把密鑰寫入其中之前這樣設定。
- 對於伺服器的其他使用者可以讀取或變更的舊 `config.env`，`npm start` 和 `npm run doctor` 會發出警告。用 `npm run doctor -- --fix` 把它設為私有，或執行：

```bash
chmod 600 config.env
```

- 以擁有 `config.env` 的使用者或 root 身分執行 `npm start`、`npm run update`、`npm run doctor` 和 `npm run backup`。其他使用者無法讀取私有的 `config.env`：`npm start`、`npm run update` 和 `npm run doctor` 會停止，並說明它屬於誰以及應該執行什麼。若要把安裝交給另一個使用者，請用 `sudo chown <user> config.env` 把該檔案交給他們。
- 沒有容器會讀取 `config.env`：`npm start` 會把其中的設定交給 Docker Compose。私有的 `config.env` 對 OneUptime 本身沒有任何影響。

若要讓某個密鑰完全不出現在 `config.env` 中，請把它以 Docker secret 的形式交給應用程式。以 `ENCRYPTION_SECRET` 為例：

:::steps
### 把金鑰放進檔案

把 OneUptime 正在使用的金鑰寫入一個只有應用程式能讀取的檔案。應用程式以 UID 1000 執行。請保留同一把金鑰：新的金鑰無法讀取 OneUptime 已加密的內容。

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### 把檔案交給應用程式

在 `docker-compose.yml` 旁邊建立 `docker-compose.override.yml`，或把以下內容加入你已有的該檔案中：

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

ingress 只有在無法向應用程式索取它的憑證時，才會讀取該金鑰。

### 讓 OneUptime 指向該檔案

在 `config.env` 中清空 `ENCRYPTION_SECRET`，並指定該檔案：

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### 重新啟動 OneUptime

```bash
npm start
```

應用程式會說明它從哪裡讀取金鑰：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

它會輸出 `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

請把金鑰的副本和你的備份放在一起：`npm run backup` 儲存的是資料庫，而還原後的資料庫需要同一個 `ENCRYPTION_SECRET`。

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

`VAPID_PRIVATE_KEY`、`LETS_ENCRYPT_ACCOUNT_KEY`、`GLOBAL_TWILIO_AUTH_TOKEN` 和以 `GLOBAL_EMAIL_` 開頭的密鑰也能以同樣的方式移出，只是不需要 ingress：只有應用程式會讀取它們。請把 `ONEUPTIME_SECRET`、`REGISTER_PROBE_KEY`、`CLICKHOUSE_PASSWORD` 和 `VALKEY_PASSWORD` 留在 `config.env` 中：ingress、探測器，以及 Docker Compose 執行的 ClickHouse 和 Valkey 也從那裡讀取它們。

### Kubernetes

chart 從 Kubernetes Secret 為每個 Pod 提供它的密鑰。若要改為從你的密鑰儲存庫讀取它們，請用 [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) 及其適用於你的儲存庫的提供者，把它們掛載為檔案：HashiCorp Vault、AWS Secrets Manager、Azure Key Vault 或 Google Secret Manager。然後讓 `NAME_FILE` 指向每個檔案。

在該發行的命名空間中建立一個名為 `oneuptime-secrets` 的 `SecretProviderClass`，讓它把金鑰放進名為 `encryption-secret` 的檔案。然後在 `values.yaml` 中加入：

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

最上層的 `extraVolumes`、`extraVolumeMounts` 和 `extraEnv` 會套用到讀取這些密鑰的每個服務，因此每個服務讀取的都是同一把金鑰。chart 仍會從它的 Secret 設定 `ENCRYPTION_SECRET`：以檔案為準，每個 Pod 啟動時，其日誌都會指出該檔案。

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

使用 `ONEUPTIME_SECRET_FILE` 時，`helm test`、doctor CronJob 和 CloudNativePG 備份報告也從同一個檔案讀取叢集金鑰，因此 chart 也會把存放該檔案的磁碟區掛載到它們的 Pod 中。這兩個 CronJob 以各自的服務帳戶執行：`<release>-doctor` 和 `<release>-postgresql-cnpg-backup-report`。依名稱放行服務帳戶的密鑰儲存庫也必須放行它們。

把安裝正在使用的金鑰放進你的密鑰儲存庫。新的金鑰無法讀取 OneUptime 已加密的內容。下面的指令會輸出 chart 產生的金鑰：

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

使用 HashiCorp Vault 時，請使用它的 CSI 提供者。Vault Agent Injector 需要在每個 Pod 上加入註解，而 chart 不允許你加入。chart 執行的資料庫的密碼保留在 chart 的 Secret 中：資料庫從那裡讀取它們。

## 保護靜態資料

OneUptime 把設定和工作佇列保存在 PostgreSQL 中，把遙測資料保存在 ClickHouse 中，把快取保存在 Valkey 中。請用你的儲存平台加密它們使用的磁碟區。備份它們，並測試還原：Enterprise Edition 會把 PostgreSQL 和 ClickHouse 備份到你執行的 S3 相容儲存空間，詳見[備份](/docs/installation/backups)。

ClickHouse 自己也會保留紀錄。它會把執行的每個查詢連同填入的值寫入 `system.query_log`，並在 `debug` 和 `trace` 日誌層級下，把它規劃的條件寫入伺服器日誌和 `system.text_log`。安全性掃描傳送它們要尋找之字詞的方式，使這些紀錄在任何日誌層級下都不會包含這些字詞。比較某個人之值的讀取也以同樣的方式傳送這些值，而且在叢集上，這些值也不會出現在傳送給每個分片並由其記錄下來的查詢中：某人搜尋的位址以及清除規則用來隱藏它的權杖、安全案例的電子郵件、位址、URL 和雜湊、在威脅情報中查詢的值、監看清單的項目、讀取其網路流量的位址、包含某個值的指標名稱，以及資料類型的模式（包括你自己的）。如果你把 ClickHouse 設定為使用舊版分析器（`enable_analyzer = 0`），某些版本（包括 24.8）的 `trace` 行仍可能顯示這些讀取之一透過索引查詢的值。其他讀取會按原樣傳送它們的值，例如日誌搜尋的文字或在篩選器中輸入的位址。OneUptime 自帶的 ClickHouse 以 `warning` 層級記錄日誌，並且只把系統日誌保留有限的時間。如果你執行自己的 ClickHouse，也請這樣做：像 [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) 中的檔案那樣，設定 `<logger><level>warning</level></logger>`，並為 `system.query_log` 和 `system.text_log` 設定 TTL。

## 修補

按照[供應鏈安全](/docs/self-hosted/supply-chain-security)所示，在每個版本執行之前檢查它，並在[升級](/docs/installation/upgrading)中閱讀它的說明。OneUptime 在 GitHub 上發布安全性公告；在無法存取網際網路的網路中，[更新檢查](/docs/self-hosted/update-checks)可以從鏡像讀取它們，並在某則公告影響你執行的版本時通知你的主管理員。

輸入閘道執行的是 nginx，OneUptime 把它建置在自己的 `nginx` 映像中，因此 nginx 的安全性修正會隨 OneUptime 的版本送到你手上。若要查看你的閘道執行的是哪個 nginx（在 Docker Compose 上，請在安裝 OneUptime 的資料夾中執行）：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### 在可以升級之前關閉 HTTP/2

只有當閘道自己為你的安裝位址終止 TLS 時，它才會在該位址的 HTTPS 連接埠上使用 HTTP/2，所用憑證可以是 Let's Encrypt 憑證（Docker Compose 上為 `PROVISION_SSL=true`，Kubernetes 上為 `ssl.provision: true`），也可以是你自己的憑證（`SSL_CERTIFICATE_FILE`、`ssl.certificate.existingSecret`）；此外，它也會在 OTLP over gRPC 連接埠 4317 上不經 TLS 使用 HTTP/2。當你自己的負載平衡器或 Ingress 在它前方終止 TLS 時，閘道在 HTTPS 連接埠上只使用 HTTP/1.1。

因此，當 nginx 修正了 HTTP/2 中的漏洞，而你暫時還無法升級 OneUptime 時，請在終止 TLS 的閘道上關閉 HTTP/2。升級才是真正的修正，這個設定只是在你能夠升級之前關閉 HTTP/2。例如，nginx 1.30.7 修正了 CVE-2026-123007 和 CVE-2026-123633，這兩個漏洞讓任何能連到閘道的人都可以使其 worker 處理程序當機，甚至可能在其中執行程式碼。使用較舊 nginx 的閘道同時存在這兩個漏洞，而且來自一個還沒有此設定的版本：請升級它。

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

然後以新的 `config.env` 重新建立容器：

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

然後套用它：

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

之後閘道的日誌會顯示 `HTTP/2 is off`。要求 HTTP/2 的請求會得到 HTTP/1.1：HTTP/2 關閉時，下面的指令輸出 `1.1`，開啟時輸出 `2`。

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **哪些會停止運作。** 傳送到你的安裝位址的 OTLP over gRPC。gRPC 需要 HTTP/2，因此閘道會拒絕匯出器的連線，匯出器會回報一個與應用層協定有關的 TLS 錯誤。OTLP over HTTP 會繼續運作，瀏覽器則會改用 HTTP/1.1。
- **持續多久。** 直到你把它改回來：`NGINX_HTTP2=on`，或在 Kubernetes 上設定 `nginx.http2: true`。重新啟動和升級都會保留它，因此一旦你的閘道執行已修正的 nginx，請把它改回來。在那之前，Docker Compose 上的 `npm start` 和 `npm run doctor`，以及 Kubernetes 上的 `helm install` 和 `helm upgrade`，都會提示它處於關閉狀態。
- **它無法修正什麼。** HTTP/2 以外的任何問題。nginx 1.30.7 也修正了 CVE-2026-118899，這是一個經由 TLS 1.3 的阻斷服務漏洞，會影響每個帶有憑證的 HTTPS 接聽程式，包括使用自有網域之狀態頁面的接聽程式。只有升級才能修正它。

## 加密與 FIPS 140

OneUptime 的映像不是經過 FIPS 140 驗證的建置。它的服務在建置時就帶有所用的密碼程式庫，例如 OpenSSL 和 AWS-LC，而其中沒有一個是經過 FIPS 140 驗證的模組。PostgreSQL、ClickHouse 和 Valkey 使用它們自己的密碼程式庫。以 FIPS 模式執行你的節點，並不會改變容器內執行的內容。

在要求使用經過 FIPS 140 驗證之密碼功能的地方：

- 在使用經過驗證之模組的負載平衡器或 Ingress 控制器上，終止來自叢集外部的 TLS，並讓叢集的內部網路留在你的邊界之內。
- 以你的儲存平台中經過驗證的模組加密資料庫的磁碟區。
- 就你的需求與 [OneUptime](mailto:sales@oneuptime.com) 聯絡。

### 後量子密碼學（TLS 1.3 混合金鑰交換）

當 OneUptime 的 nginx 入口終止 TLS 時（用於自訂網域狀態頁，或透過 `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE` 為你的安裝位址提供 HTTPS），預設會使用 `TLSv1.2 TLSv1.3`，並將後量子混合 ML-KEM 金鑰交換群組置於傳統 ECDHE 回退之前：

- **預設混合群組：** `X25519MLKEM768`、`SecP256r1MLKEM768` 與 `SecP384r1MLKEM1024`（NIST FIPS 203 ML-KEM 結合傳統 X25519 / NIST P-256 / P-384），對未宣告混合群組的用戶端自動回退至 `X25519`、`prime256v1`、`secp384r1` 與 `secp521r1`。
- **嚴格 TLS 1.3 或自訂群組：** 設定 `NGINX_SSL_PROTOCOLS="TLSv1.3"`（Helm 中為 `nginx.sslProtocols: "TLSv1.3"`）即可停用 TLS 1.2，或覆寫 `NGINX_SSL_ECDH_CURVE`（Helm 中為 `nginx.sslEcdhCurve`）以自訂 OpenSSL 群組清單。絕不接受已棄用的通訊協定（`TLSv1`、`TLSv1.1`、`SSLv3`）。 The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **可觀測性與驗證：** 入口存取記錄中的每筆 HTTPS 記錄都會寫入 `tls_proto`、`tls_cipher` 與 `tls_group`（`$ssl_curve`），方便稽核採用混合 ML-KEM 與傳統 ECDHE 的流量比例。你也可以使用 OpenSSL 3.5+ 測試即時端點：

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

這可保護 TLS 1.3 金鑰協商免於「先蒐集、後解密」的威脅。在公開 CA 與瀏覽器完成後量子簽章標準化之前，X.509 伺服器憑證仍維持傳統演算法（ECDSA/RSA），且上方的 FIPS 140 說明依然適用。

## 檢查清單

| 要求 | 在哪裡滿足 |
| --- | --- |
| 容器不以 root 執行、不允許權限提升、丟棄能力 | Helm chart 的預設值；資料庫、探測器和全域 Runner 另需 `platform.preset: restricted` |
| 沒有不必要的輸出連線 | 離線隔離安裝的 values，以及你的網路原則 |
| 加密傳輸 | 在你的負載平衡器或 Ingress 上的 TLS |
| 集中登入、多重要素驗證 | 開啟 **登入時要求使用 SSO** 的 SSO，以及你的身分提供者的驗證因素 |
| 帳戶生命週期 | 來自你的身分提供者的 SCIM |
| 工作階段限制 | 工作階段長度 |
| 防竄改且集中保存的稽核軌跡 | 稽核日誌和稽核日誌匯出 |
| 來源可知的軟體 | 映像和 chart 的簽章、SBOM、漏洞報告 |
| 密鑰不放在可讀取的檔案中 | 只有擁有者能讀取的 `config.env`；搭配 Docker secret 或 CSI 密鑰磁碟區使用的 `NAME_FILE` 設定 |
| 經過 FIPS 140 驗證的密碼功能 | 如上所述，你的負載平衡器、Ingress 和儲存空間 |

## 後續步驟

:::cards
- [NIST SP 800-53 控制項對應](/docs/self-hosted/nist-800-53): 每個控制族中 OneUptime 涵蓋什麼、哪些仍由你負責。
- [供應鏈安全](/docs/self-hosted/supply-chain-security): 在每個映像和 chart 執行之前檢查它們。
- [離線（氣隙）安裝](/docs/installation/air-gapped): 把版本帶進沒有網際網路的網路。
:::
