# 電子郵件提供者

透過電子郵件提供者的 HTTPS API 而非 SMTP 伺服器寄送 OneUptime 的郵件，支援 Amazon SES、SendGrid、Mailgun、Postmark 和 Resend。專案可以為 SMTP 設定選擇一個提供者，自行託管的安裝也可以透過提供者寄送其本身的所有郵件。API 透過 443 連接埠上的 HTTPS 連線，因此即使網路封鎖了 SMTP 連接埠，郵件仍能照常寄出；每個提供者的金鑰都會加密儲存。

:::cards
- [Amazon SES](#amazon-ses): IAM 存取金鑰、您的 AWS 帳戶中的 IAM 角色或伺服器本身的 IAM 角色，以及寄件者通過驗證的地區。
- [SendGrid](#sendgrid): 具有 Mail Send 權限的 API 金鑰。
- [Mailgun](#mailgun): API 金鑰、寄件網域及其地區。
- [Postmark](#postmark): 伺服器的 API 權杖。
- [Resend](#resend): 具有傳送權限的 API 金鑰。
- [環境變數](#透過環境變數設定伺服器的電子郵件): 透過 Helm values 或 `config.env` 設定自行託管伺服器的電子郵件。
- [疑難排解](#疑難排解): 各提供者的拒絕分別代表什麼。
:::

## 選擇提供者

:::tabs
@tab 專案
在 **專案設定 > 通知 > 通知管道** 中展開 **更多設定**，在 **自訂 SMTP 設定** 卡片中點選 **建立SMTP 設定**。在 **提供者** 步驟中輸入 **名稱** 並選擇提供者。下一個步驟會詢問該提供者的設定，**寄件者** 步驟則詢問 **寄件者電子郵件** 和 **寄件人名稱**。儲存後，可使用設定所在列的 **傳送測試電子郵件** 確認它是否正常運作。
@tab 自行託管的執行個體
在 Admin Dashboard 中開啟 **設定**，然後開啟 **通知 > 電子郵件**。在 **電子郵件伺服器設定** 卡片中點選 **編輯伺服器**，並將 **電子郵件伺服器類型** 設為該提供者。提供者的卡片會出現在其下方，例如 **Amazon SES 設定**：點選它的編輯按鈕，例如 **編輯 Amazon SES**，然後填寫提供者的設定和 **寄件者** 步驟。在所需的內容全部填妥之前，卡片會說明缺少什麼，每封郵件也都會被拒絕，並指出需要填寫的設定。 透過程式碼部署的伺服器也可以改用環境變數設定它們：請參閱 [透過環境變數設定伺服器的電子郵件](#透過環境變數設定伺服器的電子郵件)。
:::

| 提供者 | 需要填寫的內容 | OneUptime 寄送到的位址 |
| --- | --- | --- |
| Amazon SES | 存取金鑰 ID、私密存取金鑰、地區 | `https://email.<region>.amazonaws.com`（SES API v2） |
| SendGrid | API 金鑰 | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API 金鑰、網域、地區 | `https://api.mailgun.net` 或 `https://api.eu.mailgun.net` |
| Postmark | 伺服器 API 權杖 | `https://api.postmarkapp.com/email` |
| Resend | API 金鑰 | `https://api.resend.com/emails` |

每封郵件都會附上純文字部分，圖片（OneUptime 的標誌、螢幕擷取畫面）則以內嵌附件寄送。當提供者限制您的寄送速度，或在其本身一端發生錯誤時，OneUptime 會依提供者要求的時間等候後再試一次；其他任何拒絕都會連同提供者的回覆一起保存在通知日誌中。

## Amazon SES

:::steps
### 驗證寄件者

在 [Amazon SES 主控台](https://console.aws.amazon.com/ses/) 中，切換到您要用來寄送的地區，並在 **Identities** 下驗證您的寄件地址或其網域。在您的帳戶仍處於 SES 沙箱期間，也必須逐一驗證收件者，或申請生產環境存取權。

### 建立存取金鑰

為 OneUptime 建立一個 IAM 使用者，附加允許對您的身分執行 `ses:SendEmail` 的政策，然後為該使用者建立存取金鑰：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

在 AWS 上自行託管的安裝也可以不用金鑰，而是附加同一政策，[使用伺服器的 IAM 角色登入](#使用伺服器的-iam-角色登入)。 專案的設定也可以不用金鑰，而是[使用您的 AWS 帳戶中的 IAM 角色登入](#使用您的-aws-帳戶中的-iam-角色登入)。

### 填寫 Amazon SES 步驟

將 **驗證類型** 保留為 **存取金鑰**，輸入 **存取金鑰 ID** 和 **私密存取金鑰**，以及您的身分通過驗證的 **地區**，例如 `us-east-1`。
:::

### 使用伺服器的 IAM 角色登入

自行託管的安裝可以用 IAM 角色身分傳送自己的郵件，OneUptime 中不會儲存任何存取金鑰：在 AWS 上是 AWS 賦予伺服器的角色，在其他任何地方則是它透過 IAM Roles Anywhere 登入的角色。憑證會在數小時內到期，OneUptime 會在到期前取得新的憑證。這僅適用於伺服器自己的郵件：伺服器的角色是伺服器自己的 AWS 身分，而不是某個專案的。專案的 Amazon SES 設定使用存取金鑰登入，或使用[您的 AWS 帳戶中的 IAM 角色](#使用您的-aws-帳戶中的-iam-角色登入)登入。

為角色附加上述政策，然後以該角色執行 OneUptime：

:::tabs
@tab Amazon EKS
使用服務帳戶的 IAM 角色時，以信任叢集 OIDC 提供者的信任政策建立角色，並讓 Helm Chart 建立一個帶有該角色 ARN 的服務帳戶。OneUptime 的 app 和 worker Pod 會以該帳戶執行：

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

使用 EKS Pod Identity 時，改為在角色與該服務帳戶之間建立 Pod Identity 關聯，並省略註解。
@tab Amazon ECS
將角色設定為 OneUptime 工作定義的 **Task role**。
@tab Amazon EC2
將角色作為執行個體設定檔附加到執行個體。如果 OneUptime 在執行個體上的 Docker 中執行，請將執行個體中繼資料的躍點限制提高到 2，讓容器能夠存取：

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
在 AWS 之外，在你自己的伺服器上或另一個雲端中，伺服器透過 IAM Roles Anywhere 以角色身分登入，它以 X.509 證書換取角色的憑證。在 IAM Roles Anywhere 中，為你的憑證授權單位建立一個信任錨點（trust anchor），並為該角色建立一個 profile。接著把 AWS 的憑證協助程式 `aws_signing_helper`，與證書、其私密金鑰以及一個 AWS 設定檔放在同一個資料夾中，該設定檔中的 profile 會將協助程式作為其 `credential_process` 執行：

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

使用 Docker Compose 時，在 `docker-compose.yml` 旁邊的 `docker-compose.override.yml` 中以唯讀方式掛載該資料夾，並指定檔案與 profile：

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

使用 Helm Chart 時，透過 `extraVolumes` 和 `extraVolumeMounts` 從一個 Secret 掛載設定、證書及其金鑰，透過 `extraEnv` 設定 `AWS_CONFIG_FILE` 和 `AWS_PROFILE`，並把協助程式放進以 OneUptime 映像檔為基礎建置的映像檔中：一個 Secret 最多只能容納 1 MB。OneUptime 執行協助程式時不經過 shell，使用其完整路徑，最長 30 秒，而且只從它自己無法變更的設定檔執行：它能寫入的設定檔會被拒絕。
:::

接著在 Admin Dashboard 中點選 **編輯 Amazon SES**，將 **驗證類型** 選為 **此伺服器的 IAM 角色**，並輸入 **地區**。儲存後，先前儲存的存取金鑰會被移除。

OneUptime 依照 AWS SDK 的方式，依序在下列位置尋找伺服器的憑證：其環境中的 `AWS_ACCESS_KEY_ID` 和 `AWS_SECRET_ACCESS_KEY`、`AWS_PROFILE`、`AWS_CONFIG_FILE` 或 `AWS_SHARED_CREDENTIALS_FILE` 指定的 AWS profile（其金鑰或其 `credential_process`）、Web 身分權杖（`AWS_ROLE_ARN` 和 `AWS_WEB_IDENTITY_TOKEN_FILE`）、Amazon ECS 和 EKS Pod Identity 的容器憑證端點，最後是 EC2 的執行個體中繼資料服務（IMDSv2）。這三者都未設定時，OneUptime 不會讀取任何 AWS 設定檔。

### 使用您的 AWS 帳戶中的 IAM 角色登入

專案的 Amazon SES 設定可以使用您自己的 AWS 帳戶中的 IAM 角色登入，這樣 OneUptime 中不會儲存任何金鑰。OneUptime 使用自己的 AWS 身分和一個只有您的專案的郵件使用的外部 ID 登入該角色，每個工作階段持續一小時。為該角色附加上方的政策，以及一個允許 OneUptime 的 AWS 帳戶憑該外部 ID 進入的信任政策：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

在設定的 **Amazon SES** 步驟中，選擇 **你的 AWS 帳戶中的 IAM 角色** 作為 **驗證類型**。在 **角色 ARN** 下方，**在 AWS 中設定角色** 會顯示您的專案的 **外部 ID**，以及填好 OneUptime 的帳戶和您的 ID 的這份信任政策，可直接複製。用它建立角色，輸入該角色的 **角色 ARN** 和 **地區**，然後在設定所在列點選 **傳送測試電子郵件**。儲存角色會移除先前儲存的任何存取金鑰。

OneUptime 在透過角色傳送之前會檢查該角色，而且絕不會登入：

- 信任政策不要求您的專案外部 ID 的角色：任何知道其 ARN 的專案都能透過您的帳戶傳送郵件。新增 `sts:ExternalId` 條件並傳送一封測試電子郵件，它會立即再次檢查該角色。檢查大約每天進行一次，並在該角色的 CloudTrail 中顯示為一筆針對 `sts:AssumeRole` 的 `AccessDenied`。
- OneUptime 自己的 AWS 帳戶中的角色，無論其信任政策寫的是什麼。若要透過伺服器執行所在的帳戶傳送伺服器自己的郵件，請改用[伺服器的 IAM 角色](#使用伺服器的-iam-角色登入)。

外部 ID 是您的專案自己的，並不是機密。Cloud Connect 的 IAM 角色使用另一個外部 ID，因此為其中一方建立的角色絕不會被另一方登入。沒有自己的 AWS 身分的伺服器（既沒有 Cloud Connect 存取金鑰，也沒有 AWS 憑證）無法登入任何角色，該步驟會說明這一點。

## SendGrid

在 SendGrid 中，開啟 **Settings > API Keys**，建立具有 **Mail Send** 權限的金鑰，並驗證您的寄件地址（Single Sender Verification）或其網域（Domain Authentication）。在 **SendGrid** 步驟中將該金鑰填入 **API 金鑰**。

## Mailgun

在 Mailgun 中，新增並驗證您的寄件網域，例如 `mg.example.com`，然後為其建立傳送金鑰，或使用您帳戶的 API 金鑰。在 **Mailgun** 步驟中，輸入 **API 金鑰** 和 **網域**，並選擇建立該網域時所在的 **地區**：位於 Mailgun EU 地區的網域選擇 `EU`，其他網域選擇 `US`。**寄件者電子郵件** 必須是該網域下的地址。沙箱網域只會寄送給其授權的收件者。

## Postmark

在 Postmark 中，開啟負責寄送的伺服器，進入其 **API Tokens** 分頁，並複製伺服器 API 權杖：帳戶權杖無法寄送郵件。在 **Postmark** 步驟中將其填入 **伺服器 API 權杖**。**寄件者電子郵件** 必須是已確認的寄件者簽章，或已驗證網域下的地址。在 Postmark 核准您的帳戶之前，它只會寄送到您自己網域下的地址。

## Resend

在 Resend 中，於 **Domains** 下新增並驗證您的網域，然後在 **API Keys** 下建立具有傳送權限的 API 金鑰。在 **Resend** 步驟中將其填入 **API 金鑰**，並使用已驗證網域下的 **寄件者電子郵件**。Resend 本身的測試網域只會寄送到您自己的地址。

## 透過環境變數設定伺服器的電子郵件

透過程式碼部署的自行託管伺服器可以一啟動就傳送電子郵件，無需手動設定：透過環境變數設定它的電子郵件設定，可以來自 Terraform 或任何部署 OneUptime 的工具。一旦設定了 `GLOBAL_EMAIL_SERVER_TYPE`，伺服器就按這些變數所描述的方式傳送自己的電子郵件。在 Admin Dashboard 的 **設定** 中，**通知 > 電子郵件** 下儲存的設定不再使用，該頁面以唯讀方式顯示這些設定，每個欄位旁註明設定它的變數。如果要改為在 Admin Dashboard 中設定電子郵件，請將 `GLOBAL_EMAIL_SERVER_TYPE` 留空。專案的 SMTP 設定不受影響。

| 變數 | Helm 值 | 內容 |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`、`sendgrid`、`amazon-ses`、`mailgun`、`postmark` 或 `resend`。只有設定了它，OneUptime 才會讀取其他變數 |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | 每封電子郵件的寄件地址 |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | 每封電子郵件的寄件者名稱。`custom-smtp` 和 `sendgrid` 必填 |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp`（為空時也是如此），或 `microsoft-graph`，透過 OAuth 應用程式經 Microsoft Graph 傳送 |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | 郵件伺服器，例如 `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | 它的連接埠，例如 `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` 表示只透過具備有效憑證的加密連線傳送，或 `false`（為空時也是如此） |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password`（為空時也是如此）、`oauth` 或 `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | 登入所用的信箱，`oauth` 也需要。將它和密碼都留空，即不登入直接傳送 |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`，或在 `email.existingSecret.name` 中指定的 Secret | 它的密碼 |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials`（為空時也是如此）或 `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth 應用程式的用戶端 ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`，或在 `email.existingSecret.name` 中指定的 Secret | 它的用戶端密碼；對於 `jwt-bearer`，是 PEM 格式的私密金鑰 |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | 它的權杖 URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | 它的 scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`，或在 `email.existingSecret.name` 中指定的 Secret | SendGrid 的 API 金鑰 |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key`（為空時也是如此），或 `server-iam-role`，以伺服器的 IAM 角色登入 |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | 存取金鑰 ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`，或在 `email.existingSecret.name` 中指定的 Secret | 它的秘密存取金鑰 |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | 寄件者通過驗證的地區，例如 `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`，或在 `email.existingSecret.name` 中指定的 Secret | Mailgun 的 API 金鑰 |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | 寄件網域，例如 `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us`（為空時也是如此）或 `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`，或在 `email.existingSecret.name` 中指定的 Secret | Postmark 的伺服器 API 權杖 |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`，或在 `email.existingSecret.name` 中指定的 Secret | Resend 的 API 金鑰 |

只使用伺服器類型會讀取的變數：`custom-smtp` 使用以 `GLOBAL_EMAIL_SMTP_` 開頭的變數，各提供者使用其自己的變數。伺服器記錄和 Admin Dashboard 會把已設定的其他變數標為未使用。

使用 Helm 時，在 values 的 `email` 下設定它們。為了不讓密碼或金鑰出現在 Helm 隨每個 release 儲存的 values 中，請把它放進您自己的 Secret，並在 `email.existingSecret.name` 中指定該 Secret。Chart 從 `email.existingSecret.key` 中指定的鍵讀取它，未指定時從以它命名的鍵讀取：`smtpPassword`、`smtpOAuthClientSecret`、`sendgridApiKey`、`amazonSesSecretAccessKey`、`mailgunApiKey`、`postmarkServerToken` 或 `resendApiKey`。

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

Chart 會拒絕沒有 `email.serverType` 的其他 `email` 值、缺少所需密碼或金鑰的設定、同時在 values 和 Secret 中提供的密碼或金鑰，以及設定不從中讀取任何內容的 Secret。使用 Terraform 時，在 `helm_release` 上設定相同的值，並將密碼或金鑰設為敏感值。

使用 Docker Compose 時，在 `config.env` 中填寫以 `GLOBAL_EMAIL_` 開頭的設定，然後執行 `npm run start` 重新建立容器。

OneUptime 在啟動時讀取這些變數。如果其中有錯誤，例如不是數字的連接埠或缺少密碼，在修正之前伺服器不會傳送任何電子郵件；伺服器記錄、Admin Dashboard 的電子郵件設定和 `/admin/setup` 上的檢查清單會指出是哪個變數。密碼和金鑰永遠不會顯示。若要變更設定，請修改這些變數並重新啟動 OneUptime：Admin Dashboard 不會變更它們。

## 查看伺服器傳送了什麼

在自架伺服器上，Admin Dashboard 的 **設定 > 通知 > 電子郵件** 最下方是 **電子郵件日誌** 卡片。它列出伺服器透過本身設定傳送的、不屬於任何專案的每封郵件，例如密碼重設、登入連結或邀請，以及它未能傳送的每封郵件，包括專案的郵件：寄給了誰、何時、是什麼郵件，以及郵件服務的回覆。

- 開啟 **僅顯示傳送失敗的郵件**，只查看沒有寄出的郵件。
- 專案已寄出的郵件在該專案自己的日誌中，不在這裡。透過專案自有郵件伺服器傳送的郵件從不出現在這裡。
- 日誌從不保存郵件內容本身，因為密碼重設或登入連結會讓持有者直接進入。主旨中的連結會保存為 `[link]`。
- 只有主管理員可以查看。每封郵件保留 30 天。

## 讀取退信與垃圾郵件投訴

郵件服務接受了一封郵件，不代表郵件已經送達：擁有者離職後被刪除的信箱會在稍後將它退回，不想再收到狀態頁面電子郵件的訂閱者則會把它標記為垃圾郵件。將伺服器的郵件服務指向 OneUptime，它就會讀取這兩者：

- 該郵件在其專案 **電子郵件日誌** 中的那一列，會從 **成功** 變為 **已傳遞**、**已退信**（附上收件者郵件伺服器的回覆）或 **已標記為垃圾郵件**。
- 退信的地址會加入 **設定 > 通知 > 電子郵件** 上的 **郵件伺服器拒收的地址**，寄給它的郵件送達後就會從中移除。
- **OneUptime 健康狀態 > 傳遞** 會將每封退信算作未送達的郵件，並附上其 SMTP 回覆代碼。
- **設定 > 通知 > 電子郵件** 上的 **退信與垃圾郵件投訴** 卡片會顯示過去 24 小時的退信率和投訴率。投訴率超過 0.1% 或退信率達到 5%（至少五封退信）時，OneUptime 健康狀態會發出警告，這是 Amazon SES 審查帳戶的比率；達到 0.5% 和 10% 時則會要求修正，因為在這兩個比率下 SES 可能會暫停該帳戶，屆時每封郵件都會失敗。

只會讀取伺服器自己的郵件服務。透過專案自己的郵件伺服器、透過 Microsoft Graph，或在完成此設定之前傳送的郵件，會維持 **成功**。軟退信（例如信箱已滿）不會被讀取：郵件服務會再試一次。

設定時，請從卡片上的 **事件 URL** 複製該郵件服務的地址，例如 `https://oneuptime.example.com/api/notification/email/events/sendgrid`，然後：

| 郵件服務 | 在郵件服務中 | 在 **編輯電子郵件事件** 下儲存 |
| --- | --- | --- |
| Amazon SES | 建立一個 SNS 主題，並將身分或組態集的退信、投訴和傳遞通知傳送到該主題。先在這裡儲存它的 ARN，然後透過 HTTPS 將該地址訂閱到主題：OneUptime 會確認訂閱。 | 主題的 ARN，填入 **Amazon SNS 主題 ARN**。 |
| SendGrid | **Settings > Mail Settings > Event Webhook**：以該地址作為 Post URL，勾選 Delivered、Bounced 和 Spam Reports，並開啟 **Signed Event Webhook Requests**。 | SendGrid 顯示的 **Verification Key**。 |
| Mailgun | **Sending > Webhooks**：將該地址用於 Delivered Messages、Permanent Failure 和 Spam Complaints。 | **HTTP webhook signing key**。 |
| Postmark | 該 Postmark 伺服器的 **Webhooks**：在地址中放入你自己的使用者名稱和密碼，例如 `https://name:password@oneuptime.example.com/...`，用於 Delivery、Bounce 和 Spam Complaint。 | 相同的使用者名稱和密碼。 |
| Resend | **Webhooks**：該地址，用於 `email.delivered`、`email.bounced` 和 `email.complained`。 | 該 webhook 的 **Signing Secret**，以 `whsec_` 開頭。 |

未以你儲存的內容簽署的事件會被拒絕，未儲存任何內容的郵件服務所傳來的每個事件也會被拒絕：伺服器記錄會說明原因，每分鐘一次。Mailgun 的簽署金鑰、Resend 的簽署密鑰和 Postmark 密碼會加密儲存。SendGrid 的驗證金鑰是公開金鑰，主題的 ARN 也不是機密。

## 在電子郵件或探測器停止時收到通知

當伺服器的電子郵件停止運作、所有全域探測器都停止回報、某個全域探測器落後（其監測器的檢查或其網路裝置的輪詢頻率低於設定），或 App 副本不再把工作分派給探測器（連續幾分鐘對大多數探測器的工作請求回覆忙碌）時，OneUptime 會通知主管理員，恢復正常時再通知一次。探測器全是自訂探測器的伺服器也會收到關於 App 副本的通知。在同一頁面的 **故障通知** 卡片中選擇通知傳往何處：

- **推播到主要管理員的裝置** 會向主管理員登入了 OneUptime 應用程式的每部裝置傳送推播通知。在你關閉之前它一直開啟。
- **傳送簡訊到此號碼** 會透過伺服器本身的簡訊設定傳送簡訊。
- **管理員通知電子郵件** 會收到電子郵件本身以外的所有通知。
- 當以上都無法接收訊息時（例如在推播尚未送達任何裝置的新伺服器上），每位主管理員自己的電子郵件地址都會收到它，除非訊息是關於電子郵件的。

訊息絕不會透過已停止的管道傳送，因此關於電子郵件的訊息絕不會以電子郵件傳送，也絕不會透過伺服器目前無法傳送的管道傳送。某個項目恢復正常，會在 OneUptime 的下一次檢查時通知，也就是 5 分鐘內。其他任何變化都要等到距離關於同一項目的上一則訊息滿一小時，持續故障的項目則每天通知一次，並附上已持續多久。專案成員永遠不會收到通知。

關於 App 副本的通知會列出它們的名稱，說明它們拒絕向探測器分派工作已有多久，以及涉及多少個探測器。只有在半小時內沒有任何副本拒絕時，才會通知它們重新分派工作，因此反覆停止又恢復的副本只會通知一次。管理員儀表板中的 OneUptime 健康狀態會在 **探測器工作分派** 下列出它們，並依你的時區和時間格式顯示開始時間。

已開啟的 [自訂通知管道](/docs/self-hosted/custom-notification-channels#當管道停止傳遞時) 停止傳遞呼叫時也會通知，包括 **管理員通知電子郵件** 在內，並在管道恢復傳遞時再通知一次。訊息會列出管道及原因（例如 HTTP 503），但絕不包含其 URL。

全域 Runner 停止傳送心跳時，OneUptime 也會以相同方式通知他們。訊息會指出離線的是哪一個，或說明有幾個離線，以及運行手冊步驟是否仍會在另一個全域 Runner 上執行。全域 Runner 在 5 分鐘未傳送心跳後才算離線，OneUptime 本身停機的那幾分鐘絕不計入；它再次傳送心跳後就算恢復，最早在離線 6 分鐘後，因此反覆停止又啟動的 Runner 只會通知一次。請參閱 [全域 Runner 停止傳送心跳時](/docs/runbooks/agents#全域-runner-停止傳送心跳時)。

全域探測器停止回報、而另一個仍在回報時，OneUptime 也會以相同方式通知他們，並在它們全部恢復回報時再通知一次。訊息會指出該探測器、說明它已有多久沒有回報，以及它的監測器中有多少個沒有其他探測器檢查。全域探測器在 3 分鐘未回報後才算停止，OneUptime 本身停機的那幾分鐘絕不計入；每個探測器在停止時通知一次，停止期間每天通知一次。沒有任何監測器使用、且停止超過 30 天的探測器完全不會通知。Admin Dashboard 中的 OneUptime 健康狀態會列出每一個探測器及其上次回報的時間，以您的時區和您的時鐘顯示。請參閱 [診斷已中斷的探測器](/docs/probe/custom-probe#診斷已中斷的探測器)。

伺服器自身的簡訊、電話、推播通知、WhatsApp 和 Telegram 停止送出時也會通知，且絕不透過已停止的那一個。關於簡訊或電話的訊息會附上 Twilio 的錯誤代碼及其含義。

備份失敗，或一週內沒有任何備份時，也會通知，說法與 Admin Dashboard 中 **伺服器設定** 的說法相同；OneUptime 健康狀態發現的任何其他需要修正的問題也一樣：在兩次檢查都看到它時通知一次，問題持續期間每天通知一次，修正後再通知一次，並附上持續了多久。容量電子郵件已告知每位主管理員的內容，不會再以電子郵件寄給他們。

卡片會在選項下方列出它通知的所有事項、上次通知的時間，以及下一則訊息會送往何處。它會顯示推播能送達多少部裝置，並在電子郵件停止時沒有人會收到通知的情況下發出警告。**傳送測試** 會透過每種已選擇的方式傳送一則測試，並說明每種方式的結果。

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered.

#### A webhook's events

Each event is a `POST` of JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

## 疑難排解

測試郵件寄送失敗時會顯示原因。對於其他郵件，請開啟 **專案設定 > 通知 > 通知日誌** 的 **電子郵件** 分頁，然後在對應的列上選擇 **檢視狀態訊息**。

:::details "Amazon SES needs a verified identity in …"
**寄件者電子郵件** 或其網域未在設定所指定的地區中通過驗證，或者帳戶處於 SES 沙箱中而收件者未經驗證。請在該地區中進行驗證，或申請生產環境存取權。
:::

:::details "Amazon SES does not recognize the access key" 或 "did not accept the request's signature"
請檢查 **存取金鑰 ID**、該金鑰在 IAM 中是否為作用中，以及 **私密存取金鑰** 是否為與其一同建立的那一個。伺服器的時鐘不準確時，簽章也會被拒絕。
:::

:::details "The access key may not send with Amazon SES"
IAM 使用者的政策不允許對您的身分執行 `ses:SendEmail`。請新增上述政策。
:::

:::details "This server has no AWS credentials"
伺服器使用其 IAM 角色登入，但 AWS 沒有給它憑證。依照 [使用伺服器的 IAM 角色登入](#使用伺服器的-iam-角色登入) 所示以該角色執行它，然後重新啟動 OneUptime 的 Pod 或工作：Pod 會在啟動時取得其角色的設定。在 Amazon EC2 上的 Docker 中，如果執行個體中繼資料的躍點限制過低，訊息也會說明。
:::

:::details "This server's IAM role may not send with Amazon SES" 或 "did not let this server assume the role"
角色的政策不允許對您的身分執行 `ses:SendEmail`：請新增上述政策。或者，在 Amazon EKS 上，角色的信任政策不允許您叢集的 OIDC 提供者和 OneUptime 的服務帳戶執行 `sts:AssumeRoleWithWebIdentity`。
:::

:::details "This role lets OneUptime sign in without this config's external ID" 或 "This role is in this OneUptime's own AWS account"
正如[使用您的 AWS 帳戶中的 IAM 角色登入](#使用您的-aws-帳戶中的-iam-角色登入)所述，OneUptime 不會透過該角色傳送。將設定的 **在 AWS 中設定角色** 中顯示的 `sts:ExternalId` 條件新增到該角色的信任政策中，或在您自己的 AWS 帳戶中建立該角色，然後傳送一封測試電子郵件。
:::

:::details "Mailgun has no domain … in its US region"
該網域不在設定寄送到的地區中。請檢查 **網域**；如果該網域是在 EU 地區建立的，請將 **地區** 設為 `EU`。
:::

:::details "is not a confirmed sender signature in Postmark" 或 "is not a verified domain in Resend"
請在提供者的主控台中將 **寄件者電子郵件** 確認為寄件者，或驗證其網域。
:::

:::details "did not accept the API key" 或 "did not accept the server API token"
請檢查設定中的金鑰：SendGrid 的金鑰需要 Mail Send 權限，Mailgun 的傳送金鑰只適用於其本身的網域，Postmark 需要伺服器的權杖，Resend 的金鑰需要傳送權限。
:::

## 後續步驟

:::cards
- [SMTP](/docs/emails/smtp): 改為透過您自己的郵件伺服器或 Microsoft 365 寄送。
- [訂閱者與公告](/docs/status-pages/subscribers): 使用專案的 SMTP 設定寄送郵件給狀態頁面訂閱者。
:::
