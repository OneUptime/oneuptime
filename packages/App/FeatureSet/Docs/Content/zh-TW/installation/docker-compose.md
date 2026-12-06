# Docker Compose

使用 Docker Compose 在一台 Linux 伺服器上執行完整、免費的 OneUptime 執行個體。本頁帶你從一台全新的伺服器走到一個執行中的執行個體，接著說明 HTTPS、正式環境強化、備份、更新與移除。如果要開發 OneUptime 本身的程式碼，請參閱 [本機開發](/docs/installation/local-development)。

:::cards
- [安裝 OneUptime](#安裝-oneuptime): 從全新伺服器到第一個帳號，共五個步驟。
- [設定 HTTPS](#設定-https): 讓 OneUptime 取得憑證，或在前面放置你自己的代理。
- [正式環境檢查清單](#正式環境檢查清單): 真實流量進來前需要確定的事項。
- [更新 OneUptime](#更新-oneuptime): 升級到最新版本。
:::

## 運作方式

Docker Compose 會把 OneUptime 的每個部分當作容器在你的伺服器上執行。所有流量都從 `ingress` 容器進入，再由它轉送到 `app`。應用程式把資料保存在 PostgreSQL、ClickHouse 和 Valkey 中。內建的探測器會執行監控的檢查，並透過 ingress 回報結果。

```mermaid title="Docker Compose 部署"
flowchart TB
    Users["使用者與代理程式"]
    Proxy["你的反向代理<br/>（選用）"]
    Targets["你監控的網站"]
    subgraph Server["你的伺服器"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["資料存放區"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"不經代理"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|結果| Ingress
    Runner -->|工作| App
    Probe -->|檢查| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| 服務 | 映像檔 | 作用 |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | 接收連接埠 80 和 443 上的所有流量，並轉送到應用程式。當 OneUptime 管理憑證時提供 HTTPS。 |
| `app` | `oneuptime/app` | 儀表板、API、狀態頁面、遙測資料接收與背景工作程序。 |
| `probe-1` | `oneuptime/probe` | 執行監控檢查的全域探測器。它使用主機的網路。 |
| `global-runner` | `oneuptime/runner` | 內建的全域 Runner，為所有專案執行運行手冊的 JavaScript 步驟與 OneUptime AI 的程式碼修正。 |
| `postgres` | `postgres:17` | 設定與狀態：監控、事件、使用者。儲存在 `postgres` 磁碟區中。 |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | 遙測資料：日誌、指標、追蹤與例外。儲存在 `clickhouse` 磁碟區中。 |
| `valkey` | `valkey/valkey:9.1-alpine` | 快取與佇列。除非設定 `VALKEY_APPEND_ONLY=yes`，它不在磁碟上保存任何資料；設定後，排隊中的作業和已接收的遙測資料會保存在 `valkey` 磁碟區中，重新啟動後仍然保留。 |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> `valkey` 服務執行 [Valkey](https://valkey.io)，也就是 Redis 7.2 的 BSD 授權分支，透過 `config.env` 中的 `VALKEY_*` 設定來設定。任何支援 Redis 協定的伺服器都能使用——如果你偏好，可以把 `VALKEY_HOST` 指向代管的 Redis。這些設定在 13.0.0 之前名為 `REDIS_*`；舊名稱仍會被讀取，容器仍會回應主機名稱 `redis`，而且 `npm run update` 不會改寫它們，因此較舊的 `config.env` 不需要修改。

對於大規模的正式環境，或需要高可用性時，請改用 Kubernetes 上的 [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime)：Docker Compose 在一台伺服器上為每個服務只執行一份。 See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

## 需求

依照要在伺服器上執行的內容選擇伺服器規格。決定記憶體與磁碟用量的是遙測資料（日誌、指標、追蹤）；知道你的資料量後，請參閱 [規模與容量規劃](/docs/installation/sizing)。

| | 建議 | 家庭實驗室最低配置 |
| --- | --- | --- |
| **記憶體** | 16 GB | 8 GB |
| **CPU** | 8 核心 | 4 核心 |
| **磁碟** | 400 GB | 20 GB |
| **系統** | Ubuntu 22.04，或其他以 Debian、Ubuntu 或 RHEL 為基礎的 Linux | 相同 |
| **架構** | x86-64（`amd64`）或 ARM（`arm64`） | 相同 |

家庭實驗室最低配置適合個人與實驗用途——有些使用者在 Raspberry Pi 上執行 OneUptime。

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

你還需要：

- **Docker** 以及 **Docker Compose v2** 外掛程式（也就是 `docker compose` 指令）。
- **Git**，用來取得 OneUptime。
- **Node.js 和 npm**，用來執行包裝 Docker Compose 的 `npm start` 與 `npm run update` 指令碼。
- 伺服器上**未被占用的連接埠 80 和 443**。下表列出 OneUptime 在主機上使用的每個連接埠。

| 主機連接埠 | 使用者 | 設定 | 用途 |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | 儀表板、API、遙測資料接收與 Let's Encrypt 驗證。 |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | 當 OneUptime 管理憑證時，為執行個體提供 HTTPS，並為自訂網域上的狀態頁面與儀表板提供 HTTPS。 |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | 讓 `npm run backup` 和 `restore.sh` 從伺服器本機連到 PostgreSQL。它只發布在 `127.0.0.1` 上。 |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | 探測器本身的伺服器。伺服器以外不需要連到它。 |

另有一段安裝過程的 [影片導覽](https://youtu.be/j1SWmMW2oL4)。

## 安裝 OneUptime

在全新的 Ubuntu、Debian 或以 RHEL 為基礎的伺服器上，一個指令就能替你完成下面的步驟：它會安裝缺少的 Docker、Git 與 Node.js，把 release 分支複製到 `oneuptime` 資料夾，詢問大家將使用的位址，然後執行 `npm start`：

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

它也會詢問管理員帳號的電子郵件與密碼，以及你的郵件伺服器，兩者都可以按 Enter 略過。OneUptime 啟動後，它會執行 `npm run finish-setup`。這個指令會檢查管理員帳號、HTTPS、電子郵件（會寄一封測試郵件給管理員）、探測器與備份，並等待幾分鐘，讓 Let's Encrypt 憑證這類會自動到位的東西就緒。最後它會列出一份摘要，說明每個尚未完成的項目該怎麼做。若要再次檢查，請在 `oneuptime` 資料夾中執行 `npm run finish-setup`。

若要在不提問的情況下安裝（例如透過 cloud-init），請以環境變數提供答案。安裝指令碼開頭的註解列出了全部變數。下面的指令會設定 Let's Encrypt HTTPS、管理員帳號與電子郵件，並關閉註冊：

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

在正式環境中請這樣執行 OneUptime：安裝程式會建立下方的[完整儲存庫安裝](#完整儲存庫安裝)，由 `npm run update`、`npm run backup`、`npm run restore` 和 `npm run doctor` 維持它的運作。[獨立快速開始](#獨立快速開始無需複製無需-nodejs)是用來試用 OneUptime 的。

### 獨立快速開始（無需複製，無需 Node.js）

快速開始只用一個檔案執行 OneUptime，用於試用：對於你要倚賴的伺服器，請使用上方的安裝程式。快速開始沒有完整安裝的任何工具：

- `npm run update`：它會加入新設定、套用已變更的預設值，並在更新會跳過某個主要版本之前停下。快速開始改為在[更新快速開始](#更新快速開始)中重新下載檔案。
- `npm run backup` 和 `npm run restore`，以及 Admin Dashboard 的伺服器設定中顯示的有關其備份的資訊：[備份快速開始](#備份快速開始)改為手動完成。
- `npm run doctor`，以及 `npm start` 在啟動 OneUptime 前後所做的檢查。
- 依伺服器大小設定的記憶體上限：記憶體少於 16 GB 時，請依檔案開頭的說明，自己在 `.env` 中設定。
- low-RAM 和 scale 覆蓋檔、隨附的 ClamAV，以及 Valkey 的 append-only 檔案（`VALKEY_APPEND_ONLY`）。

如果你已經安裝了含 Compose v2 外掛的 Docker，並想在不複製儲存庫或不在主機安裝 Node.js 的情況下啟動 OneUptime，可以下載獨立的 `compose.quickstart.yml` 檔案，並在它旁邊放上探針的 seccomp 設定檔，然後在該資料夾中啟動：

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

首次啟動時，`init-secrets` 會在持久化的 Docker 磁碟區中產生隨機 256 位元密鑰，重新啟動時會自動重複使用；ClickHouse 設定也已直接內嵌在 Compose 檔案中。探針會像完整安裝中一樣，在受限環境中執行你的合成監測器的瀏覽器，所用的 seccomp 設定檔是 `compose.quickstart.seccomp.json`：請把它放在同一個資料夾中，否則啟動會在做出任何變更之前停止。

若要設定自訂 `HOST`、HTTPS、連接埠、電子郵件或自己的密鑰，請在 `compose.quickstart.yml` 同目錄放置標準 `.env` 檔案，然後再次執行 `docker compose -f compose.quickstart.yml up -d`。[`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) 中為應用程式、入口、探針和執行器提供的每項設定都可以在這裡使用，預設值與完整安裝中相同。值中含有 `$` 或 `#` 時，請用單引號括起來，例如 `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`：否則 Compose 會把 `$` 當作變數的開頭，把 `#` 當作註解的開頭。

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

### 完整儲存庫安裝

:::steps
### 複製 release 分支

`release` 分支包含最新版本的檔案。

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### 建立 config.env

OneUptime 的所有設定都在 `config.env` 中。從範例檔案開始：

```bash
cp config.example.env config.env
```

### 設定主機名稱

開啟 `config.env`，把 `HOST` 設為大家連到 OneUptime 時使用的網域名稱或 IP 位址，不要加上 `http://`。只有在自己的電腦上試用 OneUptime 時才保留 `localhost`。 IPv6 位址要像網址中那樣寫在方括號內，如有連接埠，寫在方括號之後：`HOST=[2001:db8::1]:8080`。

```ini title="config.env"
HOST=oneuptime.example.com
```

### 啟動 OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
第一次啟動前，請依照 [產生隨機密鑰](#產生隨機密鑰) 中的說明自行替換預留位置密鑰：只有 `npm start` 會替你完成這一步。
:::

`npm start` 會先檢查伺服器：Docker、記憶體、磁碟空間、OneUptime 使用的連接埠以及 `HOST`。遇到任何會讓 OneUptime 無法運作的問題，它都會停下來並說明要改什麼。接著它為 `config.env` 中的每個預留位置密鑰產生各自的隨機值，啟動 OneUptime，並等待每個部分都有回應。第一次啟動需要幾分鐘，因為 Docker 要下載映像檔，OneUptime 要建立資料庫。最後它輸出 **OneUptime is up!** 與要開啟的位址。

### 建立第一個帳號

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. 新執行個體上的第一個帳號會成為它的主要管理員，可以在 `/admin` 開啟 Admin Dashboard。Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

在你之後，任何能連到該頁面的人都可以註冊。若要阻止這種情況，請開啟 Admin Dashboard，前往 **設定 > 驗證**，並關閉 **允許註冊**。你邀請加入專案的人仍然可以建立帳號。To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

然後在 `/admin/setup` 完成伺服器設定，在那裡設定並測試電子郵件、簡訊和電話：請參閱[完成伺服器設定](/docs/installation/self-hosting-guide#完成伺服器設定)。
:::

### 產生隨機密鑰

`config.example.env` 中的每個密鑰都是預留位置，而這些預留位置在 GitHub 上是公開的。`npm start` 會在啟動任何內容之前為每一個產生各自的隨機值，並列出它填入的設定：

| 設定 | 保護的內容 |
| --- | --- |
| `ONEUPTIME_SECRET` | OneUptime 自身服務之間的呼叫。 |
| `ENCRYPTION_SECRET` | OneUptime 儲存的密鑰（例如整合權杖與 SMTP 密碼），以及它簽發的登入權杖。 |
| `DATABASE_PASSWORD`、`CLICKHOUSE_PASSWORD`、`VALKEY_PASSWORD` | 三個資料存放區。 |
| `REGISTER_PROBE_KEY` | 向你的執行個體註冊探測器。 |
| `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY` | Docker Compose 可以執行的全域探測器（預設執行 `probe-1`）。 |
| `GLOBAL_RUNNER_KEY` | 內建的全域 Runner，執行所有專案的 JavaScript 步驟與 AI 程式碼修正。 |
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

如果使用 Docker CLI，請在第一次啟動前自行替換預留位置：

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

最後一個指令會輸出 `0`：表示沒有剩下任何預留位置。這個迴圈使用 GNU `sed`，每台 Linux 伺服器都有。

## 設定 HTTPS

在你選擇以下兩種新增 HTTPS 的方式之一前，OneUptime 只提供一般的 HTTP：

| | 讓 OneUptime 取得憑證 | 使用你自己的反向代理 |
| --- | --- | --- |
| **TLS 終止於** | OneUptime 的 `ingress`，使用它自行更新的免費 Let's Encrypt 憑證 | 你的代理：Caddy、Nginx 或負載平衡器 |
| **你需要** | 一個指向該伺服器的公開網域名稱，以及能從網際網路連到的連接埠 80 和 443 | 一個代理，以及你網域的憑證 |
| **設定** | `PROVISION_SSL=true`、`HTTP_PROTOCOL=https` | `PROVISION_SSL=false`、`HTTP_PROTOCOL=https`、`TRUSTED_PROXY_HOPS=2` |
| **自訂網域上的狀態頁面** | 不需額外設定即可運作 | 你的代理也必須為這些網域提供服務 |

如果你把狀態頁面或儀表板放在自訂網域上，讓 OneUptime 處理 TLS 是比較簡單的做法：ingress 會自行申請並提供這些網域的憑證。

設定 `HTTP_PROTOCOL=https` 後，OneUptime 會產生 HTTPS 連結，把登入 Cookie 留在 HTTPS 上，並告訴瀏覽器只透過 HTTPS 存取你的 `HOST`。瀏覽器會在一年內、在這個名稱的所有連接埠上遵守這一點；所以如果 `HOST` 將來需要重新透過一般的 HTTP 回應，請提前一段時間把 `HSTS_MAX_AGE_SECONDS=0` 寫進 `config.env`：瀏覽器會在下次造訪時忘掉這條規則。

### 讓 OneUptime 取得憑證

:::steps
#### 將網域指向伺服器

為你的網域建立一筆 DNS `A` 記錄（IPv6 用 `AAAA`），值為伺服器的公開 IP 位址。如果新增了 `AAAA` 記錄，也要為 OneUptime 開啟 IPv6：請參閱[訪客位址](#訪客位址)。

#### 開啟憑證申請

在 `config.env` 中設定以下值：

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` 必須是網域名稱：OneUptime 無法為 IP 位址或 `localhost` 取得憑證。 留空時 `npm start` 會自動產生 `LETS_ENCRYPT_ACCOUNT_KEY`，`LETS_ENCRYPT_NOTIFICATION_EMAIL` 用於接收 Let's Encrypt 續期通知。

#### 使用新設定重新啟動

```bash
npm start
```

#### 透過 HTTPS 開啟你的執行個體

開啟 `https://oneuptime.example.com`。OneUptime 會在啟動時申請憑證，之後每小時檢查一次，並在剩餘效期少於 30 天時更新。在第一張憑證到來之前（通常在幾分鐘內），ingress 會提供一張暫時的自我簽署憑證，瀏覽器會發出警告。
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### 使用你自己的反向代理

以下步驟在與 OneUptime 相同的伺服器上執行代理。如果你的代理執行在另一台機器上，請略過第一個步驟，把代理指向這台伺服器的連接埠 80，並用雲端供應商的防火牆只讓代理連到連接埠 80 和 443：繞過代理連到 OneUptime 的訪客，可以自己選擇 OneUptime 用來計算他的位址。

:::steps
#### 將 ingress 移出連接埠 80 和 443

代理需要連接埠 80 和 443，所以要把 ingress 移到其他連接埠，並且只發布在這台伺服器的回送位址 `127.0.0.1` 上，讓訪客只能透過你的代理連到 OneUptime：

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

探測器使用主機的網路，透過 `http://localhost` 連到 OneUptime。`npm start` 會把它改到 ingress 的新連接埠 `http://localhost:8080`，並加以說明。

#### 告訴 OneUptime 它位於代理之後

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` 會讓 OneUptime 產生的連結使用 HTTPS。`TRUSTED_PROXY_HOPS=2` 會把你的代理和 OneUptime 的 ingress 都算進去，讓 OneUptime 在 IP 允許清單與速率限制中讀取訪客的真實位址。每多一層會附加 `X-Forwarded-For` 的代理（例如 CDN 或負載平衡器），就再加一。

#### 在新連接埠上重新啟動 OneUptime

```bash
npm start
```

`npm start` 會在 ingress 現在監聽的位址 `127.0.0.1:8080` 上檢查 OneUptime，最後輸出 **OneUptime is up!**

現在只有這台伺服器能連到 ingress。ingress 依主機名稱轉送請求：只有 `HOST` 和 `localhost` 能連到整個應用程式，其他任何名稱（包括位址 `127.0.0.1`）都會被當作狀態頁面的網域。所以你的代理會把瀏覽器要求的名稱 `HOST` 原樣傳過去，探測器呼叫 `http://localhost:8080`，而 `npm start` 結尾的檢查和 `npm run doctor` 一樣，會用主機名稱 `localhost:8080` 連到 `127.0.0.1:8080`。

#### 設定代理

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy 會自行取得並更新憑證、把 HTTP 重新導向到 HTTPS，並放行 WebSocket 連線。修改檔案後請重新載入 Caddy，例如使用 `sudo systemctl reload caddy`。

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
憑證路徑是 Certbot 存放 Let's Encrypt 憑證的位置；如果你的憑證來自其他地方，請使用它自己的路徑。使用 `sudo nginx -t && sudo systemctl reload nginx` 檢查檔案並重新載入 Nginx。

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### 透過代理開啟你的執行個體

開啟 `https://oneuptime.example.com`。你應該會看到 OneUptime 的登入頁面，使用的是你代理的憑證。
:::

> [!NOTE]
> 在你自己的代理之後，請透過 OTLP/HTTP（`/otlp`）傳送遙測資料。只有當 OneUptime 自己的 ingress 終止 TLS 時（`PROVISION_SSL=true`），透過 gRPC 的 OTLP 才能抵達 OneUptime。

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **更多欄位**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## 訪客位址

OneUptime 依訪客連線時所用的位址來計算每位訪客：登入限制、其他依位址的限制，以及狀態頁和儀表板的 IP 允許清單，都會讀取這個位址。有兩種部署需要一項設定，才能讓這個位址是訪客自己的位址：

| 部署 | 設定 |
| --- | --- |
| 有人透過 IPv6 存取 OneUptime，例如透過 `AAAA` 記錄 | 在 `docker-compose.override.yml` 中為 OneUptime 的網路開啟 IPv6 |
| OneUptime 前面有你自己的反向代理 | `TRUSTED_PROXY_HOPS=2`，並且 ingress 發布在 `127.0.0.1` 上（請參閱[使用你自己的反向代理](#使用你自己的反向代理)） |

OneUptime 的網路沒有開啟 IPv6 時，Docker 會用它自己的一個位址把每位透過 IPv6 來的訪客轉交給 OneUptime，OneUptime 就會把他們全部算作同一位訪客：一個人的登入失敗可能會把其他人鎖在外面。開啟 IPv6 需要 Docker Engine 27 或更新版本（`docker version` 會顯示你的版本）。

:::steps
### 開啟 IPv6

建立 `docker-compose.override.yml`（放在 `docker-compose.yml` 旁邊），或把以下內容加到你已有的檔案中；`npm start` 和 `npm run update` 會讀取它：

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### 重新啟動 OneUptime

```bash
npm stop
npm start
```

OneUptime 會先停止，再於網路開啟 IPv6 的情況下重新啟動。你的資料會保留。如果你自己的容器（例如反向代理）仍連接在 OneUptime 的網路上，Docker 無法刪除這個網路：請先把它從 OneUptime 的網路中斷連線，之後再連接回來。如果 `npm start` 因 `has active endpoints` 而停止，請中斷它的連線，然後再次執行 `npm stop` 和 `npm start`。

### 檢查網路

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

它會輸出 `"EnableIPv6": true,`。
:::

當多人從同一個私人網路位址登入時，Admin Dashboard 的 **OneUptime 健康狀態** 頁面會指出這一點，並列出可以改變它的設定。

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## 正式環境檢查清單

Docker Compose 在一台伺服器上為每個服務只執行一份，適合小型團隊與家庭實驗室。在依賴它之前，請逐項檢查這份清單。

| 面向 | 要做的事 |
| --- | --- |
| **密鑰** | `config.env` 中沒有任何值仍是 `please-change-this-to-random-value` 預留位置。請參閱 [產生隨機密鑰](#產生隨機密鑰)。對於以預留位置 `DATABASE_PASSWORD` 啟動過的安裝，請參閱 [變更資料庫密碼](#變更資料庫密碼)。 |
| **HTTPS** | 大家透過 HTTPS 連到 OneUptime，且已設定 `HTTP_PROTOCOL=https`。請參閱 [設定 HTTPS](#設定-https)。 |
| **註冊** | 團隊成員都有帳號後，在 Admin Dashboard 的 **設定 > 驗證** 下關閉 **允許註冊**。 |
| **登入連結** | 登入頁面可以透過電子郵件傳送登入連結，這需要郵件伺服器。如果不需要，請在 Admin Dashboard 的 **設定 > 驗證** 下關閉 **允許使用電子郵件連結登入**。請參閱 [使用電子郵件連結登入](/docs/introduction/your-account#使用電子郵件連結登入)。 |
| **防火牆** | 只有連接埠 80 和 443（以及 SSH）對網際網路開放。OneUptime 只在 `127.0.0.1` 上發布 PostgreSQL 的連接埠 5400。你自己發布的其他連接埠，請用雲端供應商的防火牆關閉：`ufw` 規則不適用於 Docker 發布的連接埠。 |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **訪客位址** | Admin Dashboard 的 **OneUptime 健康狀態** 頁面沒有提示多人從同一個位址登入。請參閱[訪客位址](#訪客位址)。 |
| **備份** | 每天備份 PostgreSQL，並把副本移出伺服器。請參閱 [備份與還原](#備份與還原)。 A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **電子郵件** | 已在 Admin Dashboard 的 **設定 > 通知 > 電子郵件** 下設定郵件伺服器，讓 OneUptime 能傳送邀請與通知。請參閱 [SMTP](/docs/emails/smtp)。 |
| **磁碟** | 持續留意剩餘空間。ClickHouse 會隨保留的遙測資料成長（請參閱 [規模與容量規劃](/docs/installation/sizing)）；每個容器的日誌上限為 50 MB（3 個輪替檔案）。 Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **更新** | 至少每週更新一次 OneUptime。新版本發布頻繁。請參閱 [更新 OneUptime](#更新-oneuptime)。 |
| **高可用性** | 如果需要，請改用 Kubernetes 上的 [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。 See [Move OneUptime](/docs/installation/move). |

### 變更資料庫密碼

PostgreSQL 會一直使用建立時的密碼，所以只變更 `config.env` 中的 `DATABASE_PASSWORD` 會讓 OneUptime 無法連到自己的資料庫。要為以預留位置啟動過的安裝設定專屬密碼，請同時在 PostgreSQL 和 `config.env` 中變更它，然後重新啟動 OneUptime：

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

如果你設定了 `DATABASE_BACKUP_PASSWORD` 和 `DATABASE_RESTORE_PASSWORD`，也請為它們填入新值。

## 備份與還原

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### 為備份指令碼提供資料庫密碼

在 `config.env` 中將 `DATABASE_BACKUP_PASSWORD` 留空即可自動沿用 `DATABASE_PASSWORD`（若使用外部 PostgreSQL，可另行設定備份密碼）。

### 執行備份

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

每次執行都會把結果告訴 OneUptime，因此 Admin Dashboard 中的伺服器設定會顯示上一次備份何時完成，並在備份失敗或上一次備份已超過一週時提示。傾印失敗的執行會說明這一點並以錯誤結束，這樣 cron 工作也能察覺。

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### 把備份複製到伺服器以外

與資料庫位於同一顆磁碟上的備份，無法在這顆磁碟損毀後保存下來。

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
:::

只有伺服器本機能連到 PostgreSQL：它在 `127.0.0.1` 的連接埠 5400 上回應。要從另一台機器備份它，請在那台機器上開一條 SSH 通道，然後連到那台機器自己的連接埠 5400：

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details 在私有網路位址上發布 PostgreSQL
如果私有網路中的某個工具必須不經通道連到 PostgreSQL，請同時把它發布在伺服器於該網路中的位址上，並使用獨立的連接埠。在 `docker-compose.yml` 旁邊建立 `docker-compose.override.yml`；`npm start` 和 `npm run update` 會讀取它：

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

把 `10.0.0.5` 換成伺服器自己的私有位址，絕不要使用公開位址，並先為 PostgreSQL 設定專屬密碼（請參閱 [變更資料庫密碼](#變更資料庫密碼)）。然後執行 `npm start`，PostgreSQL 也會在該位址的連接埠 5401 上回應。
:::

ClickHouse 把遙測資料保存在 Docker 磁碟區 `oneuptime_clickhouse` 中。若要連同 PostgreSQL 一起備份 ClickHouse：

- **小型執行個體**：傳入 `--with-clickhouse`（執行 `npm run backup -- --with-clickhouse`，或在 `config.env` 中設定 `BACKUP_CLICKHOUSE=true`），將每個 ClickHouse 資料表匯出到 `Backups/clickhouse-<date>T<time>Z-v<version>/`。
- **大量遙測資料（原生 `BACKUP DATABASE`）**：在 `config.env` 中將 `CLICKHOUSE_BACKUP_DESTINATION` 設為 ClickHouse 寫入備份的位置，然後執行 `npm run backup -- --clickhouse-native-backup`（或設定 `CLICKHOUSE_NATIVE_BACKUP=true`）。`File('clickhouse-{BACKUP}/')` 無需任何設定，會把備份存放在 `oneuptime_clickhouse` 磁碟區中；`S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` 會把備份存放在伺服器之外。ClickHouse 以壓縮形式寫入備份，資料列不經過指令碼。

`--with-clickhouse` 只把每個存有資料列的資料表儲存一次，不儲存建立在其上的資料表和檢視，這些由 OneUptime 自行重新建立。資料列以未壓縮的形式寫入，資料夾空間不足時會拒絕執行。兩種方式都不會儲存 Security Events 的地址保管庫和使用者保管庫，它們只在 30 天內記錄某個地址或使用者是誰。

在原生備份的目標中，`{BACKUP}` 會替換為傾印的名稱，因此每個備份都有自己的位置：ClickHouse 不會覆寫任何備份，所以含有 `{DAY}` 的目標會在一個月後、當天的備份已經存在時失敗。`File(...)` 備份需要 ClickHouse 磁碟上有可用空間，空間不足時會拒絕執行；它會隨傾印一起刪除。S3 中的備份會一直保留，直到儲存貯體本身的生命週期規則將其刪除。金鑰絕不會出現在命令列上，也不會出現在備份的輸出中。

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

若要連同 PostgreSQL 一起還原 ClickHouse，請執行 `npm run restore -- --with-clickhouse`。它會先把匯出內容還原到一個新的 ClickHouse 資料庫中，然後才用它取代 OneUptime 的資料庫，原資料庫會以 `oneuptime_old_<time>` 的名稱保留，但不含其具體化檢視。如果某個步驟失敗，ClickHouse 的資料庫會保持原樣。確認還原後的資料無誤後，請使用還原結束時列印的命令刪除舊資料庫。

若要改為還原原生備份，請執行 `npm run restore -- --clickhouse-native-restore`：它會以相同方式還原。備份會把存放位置（不含金鑰）寫在傾印旁邊的 `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` 中，因此 S3 中的備份會使用 `CLICKHOUSE_BACKUP_DESTINATION` 中的金鑰還原。當備份沒有匯出時，`--with-clickhouse` 也會還原它。若要從其他位置還原，請指定該位置：`npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`。

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## 只執行你需要的部分

許多伺服器執行 OneUptime 只為了一項工作，例如監控網站並發布狀態頁面。主管理員可以在 Admin Dashboard 的 **設定 > 產品** 中，為伺服器上的所有專案一次關閉沒人使用的產品。

- **預設組合** 一鍵設定所有開關：**監測與狀態頁面** 保留監測器、事件、待命、狀態頁面和排定維護；**事件應變** 再加上警示、SLOs、工作流程和運行手冊；**全部** 保留所有產品。**逐一選擇產品** 可切換單一產品。使用者、團隊和專案設定一律開啟。
- 已關閉的產品會從每個專案的 **產品** 選單、首頁和搜尋中消失，**專案設定 > 產品** 會將其顯示為已關閉。指向其某個頁面的連結會說明該產品已在此伺服器上關閉，以及誰可以開啟它。
- API、工作流程以及 Slack、Microsoft Teams 和 Mattermost 應用程式會拒絕建立、變更或刪除該產品的記錄，詢問 AI 也會將其排除在外。讀取仍然有效，因為保持開啟的產品會顯示其他產品的記錄：事件會列出它的監控。
- OneUptime AI 不會對該產品啟動任何工作：不會進行調查、起草事後分析、修復、程式碼修復或洞察。在運行手冊關閉期間，運行手冊仍會依其自身的排程、Webhook 和規則執行，其他任何東西都不會啟動它：無論是人、自動修復、OneUptime AI 還是安全劇本。
- 不會刪除任何內容，已在執行的內容會繼續執行：監控會繼續檢查，已發布的狀態頁面維持上線，遙測資料也會持續送達，除非你同時停止資料接收。重新開啟的產品會恢復原樣。

若要以程式碼方式設定產品，請在 `config.env` 中把 `SERVER_PRODUCTS`（Helm：`products.onThisServer`）設為 `everything`、`monitoring-and-status-pages`、`incident-response`，或依鍵名列出要保持開啟的產品，例如 `monitors,incidents,on-call,status-pages`。這是一個初始值：一旦管理員儲存了 **設定 > 產品**，就以其儲存的內容為準。

### 監測與狀態頁面設定組合

對於只監控網站和 API 並發布狀態頁面的伺服器，請在 `config.env` 中設定以下值，然後執行 `npm start`：

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| 設定 | 作用 |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | 每個專案提供監測器、事件、待命、狀態頁面和排定維護。 |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime 不保存傳送給它的任何日誌、指標、追蹤或效能剖析資料。探測器轉發的 SNMP Trap 也不會作為日誌保存，但仍會透過監測它們的監測器產生事件和警示。日誌、指標、追蹤、效能設定檔和例外顯示為已關閉。 |
| `GLOBAL_RUNNER_REPLICAS=0` | `global-runner` 服務不會啟動。只有運行手冊和 OneUptime AI 的程式碼修正會用到它。 |
| `MQTT_INGEST_ENABLED=false` | 關閉 IoT 裝置傳送資料所用的 MQTT 監聽器。 |

仍有六個服務在執行：`ingress`、`app`、`probe-1`、`postgres`、`clickhouse` 和 `valkey`。ClickHouse 會保留，因為監控會把結果和日誌保存在其中。在 Kubernetes 上，請在 Helm values 中設定 `products.onThisServer: monitoring-and-status-pages`、`telemetry.disableIngestion: true` 和 `globalRunner.enabled: false`。

**所需資源。** 在 18.3.0 版本上以 Docker Compose 測量，每個服務都限制在相同的 4 個 CPU 核心上，與 4 核心伺服器相同。記憶體為 `docker stats` 回報的值，取間隔 30 秒的五次讀數平均值：

| 服務 | 閒置時 | 100 個監測器 |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| 合計 | 1,964 MiB | 2,006 MiB |

閒置時是指 OneUptime 就緒 10 分鐘後、沒有任何監測器時。100 個監測器是指新增 100 個每分鐘檢查一次的 Website 監測器，以及一個顯示它們的公開狀態頁面 30 分鐘後。OneUptime 啟動期間，各服務會在一兩分鐘內用得更多：合計最多 3,639 MiB。閒置時，沒有任何服務使用超過十分之一個 CPU 核心。

這 30 分鐘後，PostgreSQL 的資料占用 189 MiB，ClickHouse 的資料占用 322 MiB，幾乎全是 ClickHouse 自己的日誌：監測器的檢查結果占用不到 2 MiB。

因此，這個設定組合可以在 4 個 CPU 核心、6 GB 記憶體的伺服器上執行，還為系統、Docker 和更新留有餘裕。`ingress` 中的 nginx 會為每個核心啟動一個 worker，因此在核心更多的伺服器上會用得更多：32 核心時約 655 MiB。

在預設設定下，一個探測器一次最多檢查 50 個監測器：5 個 worker（`GLOBAL_PROBE_1_MONITORING_WORKERS`），每個檢查 10 個監測器（`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`）。它一有空位就請求更多，因此每分鐘不限於 50 個監測器：用 252 個每分鐘檢查一次的網站、API 和連接埠監測器測量時，它每分鐘都檢查了其中每一個。上面的測量保留了這些預設設定：探測器每分鐘都檢查了 100 個監測器中的每一個。落後的探測器會在管理員儀表板的 OneUptime 健康狀態中提示：在 `config.env` 中調高其中任一設定，讓它一次檢查更多。

## 記憶體上限

在 Docker 可用記憶體少於 16 GB 的伺服器上，`npm start` 會為每個服務設定各自的記憶體上限，並寫入 `config.env`。如此一來，在負載高峰時，單一服務會在自己的上限內運作，而不會耗盡整台伺服器的記憶體。連同 PostgreSQL 的共用緩衝區，這些上限合計約占記憶體的五分之四，`npm start` 會輸出它設定的值。

| 設定 | 限制的對象 | 占記憶體的比例 | 至少 |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | `app` 的 Node.js 堆積，單位 MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse，單位位元組 | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | `probe-1` 的 Node.js 堆積，單位 MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | 整個 `probe-1`：它的 Node.js 程序和合成執行所用的瀏覽器 | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | `ingress` 的 Node.js 堆積，單位 MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | `global-runner` 的 Node.js 堆積，單位 MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` 在每台設定它的伺服器上都是 2048 MB：足以容納探測器和一次最多 1.5 GiB 的合成執行，因此 `probe-1` 一次只進行一次合成執行，啟動時日誌會說明這一點。它不計入那五分之四，因為一次執行的瀏覽器通常佔用 600 到 900 MiB，且只在執行期間佔用記憶體。只要 `config.env` 設定了 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` 或 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`，`npm start` 就不給 `probe-1` 設定上限，並在每次啟動時提示：18.3.0 及更早版本的 `config.env` 將它們設為 `4` 和 `1610612736`，即同時進行四次執行、每次最多 1.5 GiB，2048 MB 容納不下。清空這兩項即可設定該上限。

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. 記憶體在 16 GB 以上時，它不設定任何值，每個服務保留自己的預設值。使用低記憶體覆寫設定時它也不設定，因為該覆寫設定會自行限制每個容器。在這些設定出現之前安裝的執行個體，在 `config.env` 中有 `VALKEY_MAX_MEMORY=2gb`，`npm start` 會保留它：當它提示上限合計占記憶體過多時，請清空該設定。

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

需要超出上限記憶體的 Node.js 服務會在日誌中留下 `JavaScript heap out of memory` 並停止，然後重新啟動。如果它反覆重新啟動，`npm run doctor` 會指出需要調高的設定。ClickHouse 會拒絕會使其超出上限的查詢，已滿的 Valkey 會拒絕寫入，遙測的傳送端會重試這些寫入。 `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

## 低記憶體與擴展設定檔

除了 `docker-compose.yml` 之外，也隨附兩個 Compose 覆寫檔案，無需修改基礎檔案即可為資源有限的主機或多核心伺服器調整 OneUptime 規模。

### 低記憶體覆寫設定（4–8 GB 伺服器）

疊加 `docker-compose.low-ram.yml` 可限制容器記憶體、調整 PostgreSQL（`shared_buffers=128MB`、`effective_cache_size=384MB`、`max_connections=100`）、限制 Valkey（`VALKEY_MAX_MEMORY=256mb`）與 ClickHouse 標記快取（`64 MiB` / `32 MiB`）、停用遙測擷取並略過 `global-runner`：

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

此覆寫設定將 `ingress` 限制在 512 MiB，並將其中的 nginx 限制為兩個 worker，而非每個核心一個，因此在核心更多的伺服器上也不需要更多記憶體。如需其他數量，請在 `config.env` 中設定 `NGINX_WORKER_PROCESSES`，然後再次執行上面的指令：每個 worker 約佔 7 MiB，在 18.3.0 版本上使用四個 worker 時，`ingress` 用了 359 MiB。

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### 擴展覆寫設定與選用設定檔（16+ GB 伺服器）

疊加 `docker-compose.scale.yml` 可提高 PostgreSQL、ClickHouse 與 Valkey 的記憶體上限，並可依需求透過 Docker Compose 設定檔隔離獨立的 `worker`、`telemetry-writer` 與 `pgbouncer` 層：

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| 設定檔 | 新增內容 | 對應的 `config.env` 設定 |
| --- | --- | --- |
| `worker` | 專用 BullMQ 佇列背景工作程式（`WORKER_REPLICAS`，預設 `2`）。 | 設定 `DISABLE_QUEUE_WORKERS=true`，讓 `app` 僅處理 API、介面與擷取。 |
| `telemetry-writer` | 固定規模的 ClickHouse 匯聚寫入層（`TELEMETRY_WRITER_REPLICAS`，預設 `2`）。 | 設定 `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`。 |
| `pgbouncer` | 監聽內部連接埠 `6432` 的 PgBouncer 交易連線集區。 | 設定 `DATABASE_HOST=pgbouncer` 與 `DATABASE_PORT=6432`。 |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker` 容器只啟動佇列背景工作程式（`APP_ROLE=worker`），`telemetry-writer` 容器只啟動遙測端點（`APP_ROLE=telemetry-writer`）：兩者都不提供 API、介面或文件，也不監聽透過 gRPC 的 OTLP 或 MQTT。如需讓其中之一同時啟動 API、介面與文件，請在 `config.env` 中設定 `WORKER_APP_ROLE=all` 或 `TELEMETRY_WRITER_APP_ROLE=all`。

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## 更新 OneUptime

先備份，然後執行：

```bash
git checkout release
npm run update
```

`npm run update` 會把 `config.example.env` 中的新設定加入你的 `config.env`（你自己的值保持不變），下載新映像檔並重新啟動 OneUptime。與 `npm start` 一樣，它最後輸出 **OneUptime is up!**

重新啟動時，Docker 會給應用程式一分鐘時間停止。應用程式用這段時間完成正在執行的背景工作，並儲存它持有的資料。到這一分鐘快結束時仍在執行的工作會被停止，佇列會在幾分鐘後重新開始它。

下載之前，`npm run update` 會檢查 Docker 存放映像檔的磁碟是否有足夠空間容納新映像檔：大約是現在執行的 OneUptime 映像檔所佔的空間，再加上供資料庫使用的 2 GB。空間不足時，它會在做出任何變更之前停止，並說明需要釋放多少空間；`ONEUPTIME_SKIP_DISK_CHECK=true npm run update` 則無論如何都會更新。新版本執行起來之後，它會刪除沒有任何容器使用的舊版本映像檔，免得它們隨著一次次更新占滿磁碟。它只刪除 OneUptime 的映像檔和此安裝執行過的映像檔，絕不刪除容器正在使用的映像檔，也絕不刪除磁碟區。要保留它們，請執行 `npm run update -- --keep-old-images`，或在 `config.env` 中設定 `ONEUPTIME_KEEP_OLD_IMAGES=true`。`npm run cleanup` 在你每次執行時都會刪除它們。

升級到新的主要版本（例如從 13 到 14）可能需要更多步驟：開始前請閱讀 [升級 OneUptime](/docs/installation/upgrading)。

`config.env` 中的 `APP_TAG=release` 一律下載 Community Edition 的最新版本。若要固定在某個版本，請把 `APP_TAG` 設為該版本號碼，例如 `14.0.22`。Enterprise Edition 的標籤則是 `enterprise-release` 和 `enterprise-14.0.22`。

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## 移除 OneUptime

停止 OneUptime 並移除它的容器與網路：

```bash
npm run down
```

你的資料會保留在 `oneuptime_postgres` 和 `oneuptime_clickhouse` 磁碟區中，`oneuptime` 資料夾也會保留 `config.env` 和你的備份。若也要刪除資料：

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

然後刪除 `oneuptime` 資料夾。

> [!CAUTION]
> `--volumes` 會永久刪除所有監控、事件、使用者與全部遙測資料。如果你可能還需要其中任何內容，請先備份。

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## 執行獨立快速開始

這些步驟適用於[獨立快速開始](#獨立快速開始無需複製無需-nodejs)。請在存放 `compose.quickstart.yml` 的資料夾中執行它們。要停止它，執行 `docker compose -f compose.quickstart.yml down`：它的資料會留在它的磁碟區中，除非你加上 `--volumes`，那會永久刪除資料。

### 更新快速開始

先備份。然後把兩個檔案重新下載到同一個資料夾（你的 `.env` 仍在那裡），拉取新映像檔並啟動它們：

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

每次都要重新下載檔案：其中包含每個版本的設定及其預設值，新映像檔需要它們。在升級到新的主要版本之前，請閱讀[升級](/docs/installation/upgrading)。

### 備份快速開始

PostgreSQL 保存你設定的一切。快速開始把讀取它所需的金鑰保存在 `server-secrets` 和 `agent-secrets` 磁碟區中：`ENCRYPTION_SECRET`（用於加密 OneUptime 儲存的密碼，例如你的 SMTP 伺服器密碼）、資料庫密碼和探針的金鑰。請把資料庫和金鑰連同你的 `.env` 一起備份：

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

任何拿到 `oneuptime-secrets.tar` 的人都能讀取傾印中的內容：請把兩者都保存在伺服器之外、只有你能讀取的地方。ClickHouse 中的遙測資料不在其中。每天備份一次（例如用 cron），然後在 Admin Dashboard 的伺服器設定中確認 **此伺服器已有備份**。

### 還原快速開始

還原到一個從未啟動過的快速開始中：放在另一台伺服器上的資料夾裡，或本伺服器上另一個名稱的資料夾裡，因為 Docker Compose 會依資料夾名稱命名磁碟區。像[獨立快速開始](#獨立快速開始無需複製無需-nodejs)中那樣把兩個檔案放進去，再放入你的 `.env`、`oneuptime.dump` 和 `oneuptime-secrets.tar`，然後執行：

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

金鑰會在 PostgreSQL 建立之前放回，因此 PostgreSQL 會用舊的資料庫密碼建立，OneUptime 也能讀取舊伺服器加密的內容，包括你的 SMTP 密碼。備份可以還原到建立它的 OneUptime 版本或更新的版本上。要還原到已經啟動過的快速開始中，請先用 `docker compose -f compose.quickstart.yml down --volumes` 刪除它的資料。

## 檢查你的安裝

遇到問題時，在 `oneuptime` 資料夾中執行 doctor：

```bash
npm run doctor
```

它會列出出錯的地方，最嚴重的排在最前，每行都附有確切的修正方法，最後顯示 **Everything looks right.** 或需要修正的問題數量。它會檢查每個容器，並顯示未執行容器日誌的最後幾行，還會檢查 `config.env`、`HOST` 能否到達這台伺服器、前方的代理伺服器是否傳遞了主機名稱和 `X-Forwarded-Proto`、`PROVISION_SSL` 開啟時的憑證以及可用磁碟空間。它還會詢問 OneUptime 對自身的了解：PostgreSQL、ClickHouse 和 Valkey、遷移、佇列、版本，以及伺服器的設定步驟，例如電子郵件和探測器。標記為 • 的行是值得了解的資訊，並非故障，也不計入數量：這台伺服器上關閉了哪些產品，以及是在哪裡設定的。如果 `SERVER_PRODUCTS` 中有 OneUptime 不認識的名稱，會標記為 ! 提醒你查看。`npm start` 結束時也會做同樣的檢查，只列出需要處理的問題。 The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

如需同時查看每個服務最近的錯誤（每條都標明服務名稱）：

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

當有標記為 ✗ 的問題需要修正時，它以結束代碼 `1` 結束，因此可以在指令碼中執行。Admin Dashboard 會在 **OneUptime 健康狀態** 頁面頂端顯示 OneUptime 對自身的了解，在 Kubernetes 上則由 `HelmChart/Public/diagnose.sh` 輸出，它還會檢查使用者開啟的位址及其憑證。

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime 健康狀態** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

應用程式啟動時會等待 PostgreSQL、Valkey 和 ClickHouse，直到每一個都有回應，而不是重新啟動。每次重試時，它的日誌都會說明在等哪一個、原因以及要檢查什麼。doctor 也會顯示同樣的原因：

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

修正該行指出的問題，然後執行 `npm start`。如果希望應用程式在一段時間後停止，請在 `config.env` 中將 `DATASTORE_BOOT_WAIT_TIMEOUT_MS` 設為該時長（毫秒）。

應用程式程式碼沒有捕捉的錯誤會讓應用程式停止，然後 Docker 會重新啟動它：應用程式無法知道這個錯誤留下了哪些做到一半的事。停止之前，應用程式最多用 10 秒完成它能完成的工作。這時它的日誌中有一行以 `Uncaught exception` 開頭，並說明錯誤發生在程式碼的哪裡。`npm run doctor -- --logs` 也會顯示這一行。如果希望應用程式在這類錯誤之後繼續執行，請在 `config.env` 中設定 `EXIT_ON_UNCAUGHT_EXCEPTION=false`。

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## 疑難排解

先執行 `npm run doctor`：它會指出下面大多數問題，並提供修正方法。

:::details npm start 在啟動 OneUptime 之前停止
`npm start` 會先檢查伺服器，遇到任何會讓 OneUptime 無法運作的問題都會停下來：缺少 Docker 或其 Compose 外掛程式、Docker 未執行或你的使用者無權使用、某個連接埠被其他程式占用，或是 `HOST` 為任何瀏覽器都開不了的位址。每一行標有 ✗ 的內容都說明了要改什麼。改好後再次執行 `npm start`。如果某項檢查對你的伺服器判斷有誤，可以略過檢查啟動：

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details 執行 npm start 時 Docker 顯示 "permission denied"
你的使用者無法連到 Docker 精靈程序。把該使用者加入 `docker` 群組，然後登出再重新登入：

```bash
sudo usermod -aG docker $USER
```
:::

:::details ingress 無法啟動，因為連接埠 80 或 443 已被占用
伺服器上的另一個程式（通常是網頁伺服器）占用了該連接埠。`npm start` 會在啟動任何內容之前檢查連接埠，如果占用連接埠的是 Docker 執行的容器，還會列出它的名稱。停止該程式，或把 ingress 移到其他連接埠，並依照 [使用你自己的反向代理](#使用你自己的反向代理) 中的說明把該程式放在 OneUptime 前面。
:::

:::details npm start 以 "Maximum retries reached" 結束
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

`npm start` 最後的檢查在 OneUptime 回應之前就放棄了。第一次啟動時要下載映像檔與建立資料庫，所需時間可能比檢查等待的時間還長。查看正在執行的內容並閱讀日誌：

```bash
npm run ps
npm run logs
```

所有容器都執行後，用 `npm run status-check` 再次執行檢查。它會在 `ONEUPTIME_HTTP_PORT` 發布 ingress 的位址和連接埠（例如 `127.0.0.1:8080`）上，像伺服器上的瀏覽器那樣用主機名稱 `localhost` 檢查 ingress。如果 `PROVISION_SSL=true`，它還會在 `STATUS_PAGE_HTTPS_PORT` 發布 ingress 的地方，透過 HTTPS 檢查 `HOST`。
:::

:::details 瀏覽器顯示 "此位址未設定 OneUptime"
你是用 `HOST` 以外的位址開啟 OneUptime 的，例如在 `HOST` 仍為 `localhost` 時使用了伺服器的 IP 位址。頁面會顯示與你開啟的位址對應的 `HOST` 行，並提供複製按鈕：把這一行寫入 `config.env`，然後執行 `npm start`。如果你開啟的就是 `HOST` 中的位址，而頁面指出你的代理伺服器沒有傳遞該位址，請讓代理伺服器原樣傳遞瀏覽器要求的主機名稱：Caddy 預設就會這樣做，Nginx 要用 `proxy_set_header Host $host;`，Apache 要用 `ProxyPreserveHost On`。
:::

:::details 部分頁面能載入，但即時更新或上傳失敗
請透過 `HOST` 中的位址開啟 OneUptime。ingress 依主機名稱轉送請求：只有 `HOST` 和 `localhost` 能連到整個應用程式，其他任何名稱（例如伺服器的 IP 位址）都會被當作狀態頁面的網域。把 `HOST` 設為大家實際使用的名稱，然後執行 `npm start`。
:::

:::details 註冊或登入失敗，顯示 "Page not found"
註冊頁面能載入，但註冊失敗並顯示 `Page not found - /identity/signup`，登入失敗並顯示 `Page not found - /identity/login`。請求以 `HOST` 以外的主機名稱到達 OneUptime，所以 ingress 把它當作狀態頁面的自訂網域來轉送，而那裡不提供 OneUptime 本身的註冊和登入。請檢查以下兩項：

- `HOST` 是大家開啟的位址；如果使用連接埠，就要帶上連接埠，例如 `oneuptime.example.com:8080`。修改後執行 `npm start`。
- OneUptime 前面的代理伺服器原樣傳遞瀏覽器要求的主機名稱。Caddy 預設就會這樣做，Nginx 要用 `proxy_set_header Host $host;`（見[使用你自己的反向代理](#使用你自己的反向代理)），Apache 要用 `ProxyPreserveHost On`。
:::

:::details 設定 PROVISION_SSL 後瀏覽器對憑證發出警告
在 Let's Encrypt 簽發憑證之前，ingress 會提供一張暫時的自我簽署憑證。如果警告持續超過幾分鐘，請檢查：

- `HOST` 是網域名稱，而不是 IP 位址或 `localhost`。
- 網域的 DNS 記錄指向這台伺服器。
- 連接埠 80 能從網際網路連到，讓 Let's Encrypt 驗證該網域。

當申請失敗時，應用程式會記錄一則以 `CoreSSL:EnsurePrimaryHostCertificate` 開頭、後面接著原因的錯誤：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details 移動 ingress 連接埠後，內建探測器顯示已中斷連線
Admin Dashboard 在 **設定 > 所有專案共用 > 全域探測器** 下列出該探測器。它透過 `GLOBAL_PROBE_1_ONEUPTIME_URL` 連到 OneUptime，預設值為 `http://localhost`（連接埠 80）。只要它指向 `localhost`，`npm start` 就會把它改到 ingress 的連接埠。如果你把它設成其他位址，或是以 Docker CLI 啟動 OneUptime，請把它設為 ingress 的新連接埠，例如 `http://localhost:8080`，然後重新啟動 OneUptime。
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **OneUptime 健康狀態 > 診斷記錄** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **執行個體記錄** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## 後續步驟

:::cards
- [完成伺服器設定](/docs/installation/self-hosting-guide#完成伺服器設定): 先是電子郵件，然後是簡訊和電話，每一項都附測試。
- [快速開始](/docs/introduction/quickstart): 你的第一個監測器、第一個值班政策和第一個狀態頁面。
- [升級 OneUptime](/docs/installation/upgrading): 每個主要版本需要你做的事。
- [自行託管架構](/docs/self-hosted/architecture): 各元件如何搭配運作。
:::
