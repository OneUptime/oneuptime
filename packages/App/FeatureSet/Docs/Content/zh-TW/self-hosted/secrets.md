# 密鑰

自行託管的 OneUptime 會用一把金鑰 `ENCRYPTION_SECRET` 加密它儲存的認證資訊。請把它的副本和備份放在一起：沒有它就還原的備份，會把其中的每一項認證資訊都讀成空白。本頁列出安裝擁有的每一項密鑰、它保護什麼、變更它會造成什麼問題，以及如何變更它。

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): 它保護什麼，以及在哪裡設定。
- [OneUptime 如何檢查它](#oneuptime-如何檢查它): 資料庫中的一段已知文字，每次啟動時讀取。
- [當它不符時](#當-encryption_secret-與資料庫不符時): 把它設回寫入資料時所用的值。
- [輪替 ENCRYPTION_SECRET](#輪替-encryption_secret): 在 Docker Compose 上用一個指令，在 Kubernetes 上用一個 Job。
- [其他密鑰](#其他密鑰): 叢集金鑰、探測器和 Runner 金鑰、資料存放區密碼、VAPID 和 Let's Encrypt 金鑰。
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` 會加密 OneUptime 儲存的每一項認證資訊：伺服器的 SMTP、Twilio 和電子郵件供應商設定、單一登入的用戶端密碼、監控密鑰、工作流程變數、整合權杖，以及 OneUptime 從 Let's Encrypt 取得之憑證的私密金鑰。它也是每個密碼雜湊的金鑰，以及用來查詢每個 API、探測器、Runner、代理程式和擷取金鑰之雜湊的金鑰。

| 安裝方式 | 設定位置 |
| --- | --- |
| Docker Compose | `config.env` 中的 `ENCRYPTION_SECRET`。`npm start` 會在新安裝上為它設定一個隨機值。 |
| Kubernetes | Helm values 中的 `encryptionSecret`、chart 建立的 `<release>-secrets` Secret 中的 `encryption-secret` 鍵，或用於你自己 Secret 的 `externalSecrets.encryptionSecret`。 |

在儲存了認證資訊的安裝上，絕不要只編輯這個值來變更它：那樣的話，每一項認證資訊都會被讀成空白。請改為[輪替它](#輪替-encryption_secret)。

## OneUptime 如何檢查它

資料庫保存一段已知文字，在 OneUptime 第一次啟動時以 `ENCRYPTION_SECRET` 加密。每次啟動都會以一次解密讀取它：

- **能解密**：沒有任何訊息。
- **無法解密**：OneUptime 不會啟動，因此不會用錯誤的金鑰寫入任何東西。它的日誌會用一行說明原因（`LOG_LEVEL` 為 `OFF` 以外的任何值時都會），`npm run doctor` 和 `diagnose.sh` 也會說明。

在這項檢查之前就執行過某個版本的安裝，還沒有已知文字。它第一次啟動時會改為讀取它所儲存的部分認證資訊作為樣本，並且只有在每一項都能以 `ENCRYPTION_SECRET` 解密時，才會寫入已知文字。無法全部解密時，Admin Dashboard 的 **OneUptime 健康狀態** 頁面和日誌會說明 `ENCRYPTION_SECRET` 不是正確的金鑰，而 OneUptime 仍會啟動。

`npm run restore` 會在做出任何變更之前以相同方式檢查備份，而 Enterprise Edition 的還原在還原以另一個 `ENCRYPTION_SECRET` 建立的備份之前，會要求你勾選一個方塊。

## 當 ENCRYPTION_SECRET 與資料庫不符時

OneUptime 會顯示：

> ENCRYPTION_SECRET 不是加密此資料庫時所用的金鑰：已儲存的憑證會讀取為空值，密碼登入會失敗，API、探測器和擷取金鑰也會不符。

當 `ENCRYPTION_SECRET` 在資料寫入之後被變更時，就會發生這種情況：搬移到使用新 `config.env` 的新伺服器、把備份還原到另一個安裝上、重新安裝 Helm 而建立了新的 `<release>-secrets` Secret，或是打錯字。

:::steps
### 找出寫入資料時所用的值

請在你的 `config.env` 備份、你的密鑰儲存庫，或寫入資料之發行的 Secret 中尋找：

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

在[獨立快速開始](/docs/installation/docker-compose#獨立快速開始無需複製無需-nodejs)上，如果它的 `.env` 設定過 `ENCRYPTION_SECRET`，就在你對該 `.env` 的備份中尋找；否則在 `oneuptime-secrets.tar` 中尋找，它是快速開始存放金鑰的 `server-secrets` 磁碟區的[備份](/docs/installation/docker-compose#備份快速開始)。下面的指令會從備份中印出它：

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### 將 ENCRYPTION_SECRET 設回該值

使用 Docker Compose 時，把它放進 `config.env` 並執行 `npm start`。使用 Kubernetes 時，把 `encryptionSecret`（或你提供給 chart 的 Secret）設為該值，然後執行 `helm upgrade`。當 `ENCRYPTION_SECRET_FILE` 指定了一個檔案時，OneUptime 會改從該檔案讀取金鑰，而且只在啟動時讀取：把該值放進那個檔案，或放進該檔案所來自的密鑰儲存庫，然後重新啟動 OneUptime（`npm start`，或 `kubectl rollout restart deployment -n <namespace>`）。

在獨立快速開始上，把它寫入 `compose.quickstart.yml` 旁邊的 `.env` 中的 `ENCRYPTION_SECRET`，然後執行 `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`：它的 `init-secrets` 會在 OneUptime 啟動前把它寫入 `server-secrets` 磁碟區。
:::

沒有那個值，就無法讀回已儲存的認證資訊。若仍要用現有的金鑰啟動 OneUptime，請設定 `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`：使用 Docker Compose 時設定在 `config.env` 中，使用 Kubernetes 時設定在 chart 的 `extraEnv` 中：

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

在獨立快速開始上，在 `compose.quickstart.yml` 旁邊的 `.env` 中設定 `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`，然後執行 `docker compose -f compose.quickstart.yml up -d`。

OneUptime 便會啟動，每次啟動時都說明金鑰不符，並從此以現有的金鑰加密它寫入的內容。請重新輸入每一項已儲存的認證資訊，並建立新的 API、探測器和擷取金鑰。`ENCRYPTION_SECRET` 正確之後，請移除這項設定：以兩把金鑰加密的混合值，比任何一把金鑰單獨加密的值都更難復原。 若寫入資料時所用的金鑰已永久遺失，請改以一個刻意的步驟收尾：將 OneUptime 現有的金鑰設為資料庫的金鑰。這個步驟會要求你輸入 `adopt`，以該金鑰寫入資料庫的金鑰檢查值，讓 OneUptime 在每次啟動時重新檢查它，並依資料表、欄和列列出仍無法以它解密的儲存值：這些就是需要重新輸入的認證資訊。接著移除這項設定，**OneUptime 健康狀態** 中的 **加密金鑰** 發現就會消失：

:::tabs
@tab Docker Compose
在安裝 OneUptime 的資料夾中，先查看它列出的內容，再將該金鑰設為資料庫的金鑰：

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

接著從 `config.env` 移除 `ALLOW_ENCRYPTION_SECRET_MISMATCH`，並執行 `npm start`。
@tab Kubernetes
在該發現上按下 **採用 ENCRYPTION_SECRET**。在大型資料庫上，它的清單可能在 20 秒後停止：在 app Pod 中試執行會列出每個值，且不做任何變更：

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

接著從 `extraEnv` 移除 `ALLOW_ENCRYPTION_SECRET_MISMATCH`，並執行 `helm upgrade`。
:::

在獨立快速開始上，在該發現上按下 **採用 ENCRYPTION_SECRET**，接著從 `compose.quickstart.yml` 旁邊的 `.env` 移除 `ALLOW_ENCRYPTION_SECRET_MISMATCH`，並執行 `docker compose -f compose.quickstart.yml up -d`。

## 輪替 ENCRYPTION_SECRET

當 `ENCRYPTION_SECRET` 仍是 `config.example.env` 隨附的預留位置，或可能已外洩時，請輪替它。輪替會以新金鑰作為 `ENCRYPTION_SECRET`、舊金鑰作為 `ENCRYPTION_SECRET_PREVIOUS` 執行 OneUptime，然後以新金鑰重新加密每個已儲存的值：

- 設定了 `ENCRYPTION_SECRET_PREVIOUS` 期間，OneUptime 能讀取任一把金鑰加密的內容，但只以新金鑰寫入，因此它會全程持續執行，而期間重新啟動的 Pod 也能讀取所有內容。
- 每一項已儲存的認證資訊都會以寫入它的金鑰解密，再重新加密，逐一資料表、分成小批次進行。探測器、Runner、代理程式、擷取、監測器和工作流程金鑰的查詢雜湊，會從金鑰本身重新產生，因此這些金鑰會繼續運作。
- 密碼、API 金鑰、主 API 金鑰、SCIM 持有人權杖和封鎖清單來源的密鑰只以金鑰的雜湊保存，絕不保存其文字，因此無法重新加密。設定了 `ENCRYPTION_SECRET_PREVIOUS` 期間，它們仍然有效，並會在第一次使用時以新金鑰重新雜湊。
- 每個使用者都會被登出，因為登入權杖是以 `ENCRYPTION_SECRET` 簽署的，而且每個雙重驗證備用代碼都會失效：使用者需要重新登入並建立新的備用代碼。已寄出的密碼重設和驗證連結也會失效。
- 例外、安全偵測，以及私人事件和警示所開啟的片段，是依以 `ENCRYPTION_SECRET` 產生的指紋分組的：輪替之後才到達的項目會開始新的群組，而不會併入之前的群組。搜尋某位終端使用者的工作階段重播時，只有在設定了 `ENCRYPTION_SECRET_PREVIOUS` 期間，才會找到輪替之前錄製的工作階段。依使用者的抹除請求會抹除此人在輪替之前與之後的工作階段，無論請求中給的是此人的哪一個鍵。
- 輪替之前建立的備份只能以舊金鑰還原。請把舊金鑰和這些備份保存在一起。

試執行不會變更任何東西：它會計算含有加密值的資料列數、檢查其中的樣本能否以舊金鑰解密，並列出尚未重新雜湊的 API 金鑰和 SCIM 權杖，以及有多少使用者自那之後尚未登入。因任何原因中途停止的輪替，都以相同方式再次執行，它會接續進行：已重新加密的內容能以新金鑰讀取，並保持原樣。

:::tabs
@tab Docker Compose
:::steps
### 查看輪替會做什麼

在安裝 OneUptime 的資料夾中：

```bash
npm run rotate-encryption-secret
```

當 `ENCRYPTION_SECRET` 不是加密資料庫所用的金鑰時，它會停止，不做任何變更。

### 用一個指令輪替

```bash
npm run rotate-encryption-secret -- --apply
```

它在開始之前會先詢問。接著它會在 `config.env` 旁邊複製一份，給 `ENCRYPTION_SECRET` 一個新的隨機值，把舊值給 `ENCRYPTION_SECRET_PREVIOUS`，以兩者重新啟動 OneUptime，並以新金鑰重新加密每個已儲存的值。

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### 從 config.env 移除舊金鑰

不時再次執行 `npm run rotate-encryption-secret`。當它不再列出任何需要重新雜湊的 API 金鑰或 SCIM 權杖，或你已為它列出的項目建立了新的金鑰和權杖之後，請從 `config.env` 中移除 `ENCRYPTION_SECRET_PREVIOUS`，然後執行 `npm start`。到那時仍未登入的使用者，需要重設密碼後才能登入。在輪替完成之前，沒有舊金鑰時 OneUptime 不會啟動：請把它放回去，然後再次執行輪替。
:::
@tab Kubernetes
:::steps
### 把舊金鑰保存在 Secret 中

把發行目前使用的值複製到一個專屬的 Secret 中。使用 chart 自己的 Secret 時：

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### 讓 Pod 同時以兩把金鑰執行

設定新金鑰（`encryptionSecret`，或 `externalSecrets.encryptionSecret` 指定的 Secret），指定舊金鑰，然後升級：

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

等待每個 Pod 都執行新的發行：仍只以舊金鑰執行的 Pod 寫入的值，輪替必須再次找出來。

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### 執行輪替 Job

以 `encryptionSecretRotation.runJob: true` 再升級一次。`<release>-rotate-encryption-secret-<revision>` Job 會以新金鑰重新加密每個已儲存的值。它的日誌會說明它做了什麼，並列出尚未重新雜湊的 API 金鑰和 SCIM 權杖：

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

如果它失敗，請再次升級以重新執行它：它會接續進行。

### 從發行中移除舊金鑰

當 Job 的日誌（或之後再次執行的日誌）不再列出任何需要重新雜湊的 API 金鑰或 SCIM 權杖時，請把 `runJob` 設回 `false`，清空 `encryptionSecretRotation.previousSecret`，然後升級。在輪替完成之前，沒有舊金鑰時 Pod 不會啟動。
:::
:::

## 其他密鑰

這些密鑰都不會加密 OneUptime 儲存的內容，因此每一個都可以只透過設定來變更，代價如下所述。

當 `ONEUPTIME_SECRET` 或 `REGISTER_PROBE_KEY` 未設定，或仍是 OneUptime 儲存庫隨附的值，或某個資料存放區密碼仍是這樣的值時，Admin Dashboard 的 **OneUptime 健康狀態** 頁面會提示，並指出該設定，但絕不顯示其值。

### ONEUPTIME_SECRET

OneUptime 自己的服務彼此出示的叢集金鑰。在 Docker Compose 上，請在 `config.env` 中設定新值並執行 `npm start`，它會以新值重新建立每個容器。在 Kubernetes 上，請設定 `oneuptimeSecret`（或 `externalSecrets.oneuptimeSecret`）並升級：在每個 Pod 都執行新的發行之前，舊 Pod 與新 Pod 之間的呼叫會被拒絕。

### REGISTER_PROBE_KEY

探測器註冊為全域探測器時出示的金鑰。已註冊的探測器會繼續運作。你在安裝之外執行的探測器，從此以後會以新值註冊：請在那裡也設定它。在 Docker Compose 上，請在 `config.env` 中設定它並執行 `npm start`；在 Kubernetes 上，請設定 `registerProbeKey`（或 `externalSecrets.registerProbeKey`）並升級。

### 探測器和 Runner 金鑰

隨附的全域探測器和 Runner 會出示 `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY` 和 `GLOBAL_RUNNER_KEY`，並在每次啟動時以它們重新註冊：在 `config.env` 中設定新值並執行 `npm start`，監控不會中斷。新增到專案的探測器或 Runner 擁有 OneUptime 產生的金鑰：探測器頁面上的 **重設探測器金鑰** 按鈕，或 Runner 頁面上的 **重設 Runner 金鑰** 按鈕，會產生新的金鑰，再由你提供給探測器或 Runner。輪替 `ENCRYPTION_SECRET` 會讓這些金鑰全都繼續有效。

### 資料存放區密碼

`DATABASE_PASSWORD` 是 PostgreSQL 的密碼，而 PostgreSQL 只在建立資料庫時採用它：請先在 PostgreSQL 中變更密碼（`ALTER USER`），然後在 `config.env` 中設定相同的值並執行 `npm start`。Docker Compose 執行的 ClickHouse 和 Valkey 在每次啟動時都會採用 `CLICKHOUSE_PASSWORD` 和 `VALKEY_PASSWORD`，因此只要在 `config.env` 中設定新值並執行 `npm start` 即可，ClickHouse 也會保留它的資料。不是由 OneUptime 執行的資料存放區，請先在管理它的地方設定新密碼，再設定到 OneUptime 的設定或你的 Helm values 中。

### VAPID 金鑰

`VAPID_PUBLIC_KEY` 和 `VAPID_PRIVATE_KEY`（chart 的 `vapid` 值）用於簽署瀏覽器推播通知。新的一組金鑰會讓以舊金鑰訂閱的每個瀏覽器都停止接收：使用者需要重新開啟瀏覽器通知。請同時設定兩者，然後執行 `npm start` 或升級。

### Let's Encrypt 帳戶金鑰

`LETS_ENCRYPT_ACCOUNT_KEY`（chart 的 `letsEncrypt.accountKey` 或 `letsEncrypt.existingSecret`）是 OneUptime 為自訂網域申請憑證時所用的帳戶。留空時，OneUptime 會自行建立一個，並以 `ENCRYPTION_SECRET` 加密儲存。新的金鑰就是新的帳戶：已簽發的憑證會繼續有效，而續約會以新帳戶申請。
