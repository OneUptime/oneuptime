# メールプロバイダー

OneUptime のメールを、SMTP サーバーの代わりにメールプロバイダーの HTTPS API から送信します。対応しているのは Amazon SES、SendGrid、Mailgun、Postmark、Resend です。プロジェクトでは SMTP 設定でプロバイダーを選べます。セルフホストのインストールでは、OneUptime 自身のメールをすべてプロバイダー経由で送信できます。API にはポート 443 の HTTPS で接続するため、SMTP のポートをブロックしているネットワークからでもメールを送信でき、各プロバイダーのキーは暗号化して保存されます。

:::cards
- [Amazon SES](#amazon-ses): IAM のアクセスキー、AWS アカウントの IAM ロール、またはサーバー自身の IAM ロールと、送信者を検証したリージョン。
- [SendGrid](#sendgrid): Mail Send のアクセス権を持つ API キー。
- [Mailgun](#mailgun): API キー、送信ドメインとそのリージョン。
- [Postmark](#postmark): サーバーの API トークン。
- [Resend](#resend): 送信のアクセス権を持つ API キー。
- [環境変数](#環境変数でサーバーのメールを設定する): Helm の values または `config.env` から、セルフホストのサーバーのメールを設定します。
- [トラブルシューティング](#トラブルシューティング): 各プロバイダーの拒否とその意味。
:::

## プロバイダーを選ぶ

:::tabs
@tab プロジェクト
**プロジェクト設定 > 通知 > 通知チャネル** で **その他の設定** を開き、**カスタム SMTP 設定** カードで **SMTP 設定を作成** をクリックします。**プロバイダー** ステップで **名前** を入力し、プロバイダーを選びます。次のステップではそのプロバイダーの設定を、**送信者** ステップでは **送信元メールアドレス** と **差出人名** を尋ねられます。保存すると、設定の行にある **テストメールを送信** で動作を確認できます。
@tab セルフホストのインスタンス
Admin Dashboard で **設定** を開き、**通知 > メール** を開きます。**メールサーバー設定** カードで **サーバーを編集** をクリックし、**メールサーバーの種類** としてプロバイダーを選びます。その下に **Amazon SES設定** のようなプロバイダーのカードが表示されます。**Amazon SESを編集** のような編集ボタンをクリックし、プロバイダーの設定と **送信者** ステップを入力します。必要な設定がそろうまでは、カードに足りないものが表示され、メールはどれも、入力すべき設定を示して拒否されます。 コードからデプロイするサーバーでは、代わりに環境変数でこれらを設定できます。[環境変数でサーバーのメールを設定する](#環境変数でサーバーのメールを設定する) を参照してください。
:::

| プロバイダー | 必要な設定 | OneUptime の送信先 |
| --- | --- | --- |
| Amazon SES | アクセスキー ID、シークレットアクセスキー、リージョン | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | API キー | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | API キー、ドメイン、リージョン | `https://api.mailgun.net` または `https://api.eu.mailgun.net` |
| Postmark | サーバー API トークン | `https://api.postmarkapp.com/email` |
| Resend | API キー | `https://api.resend.com/emails` |

どのメールにも、テキストパートと、インライン添付ファイルとしての画像 (OneUptime のロゴやスクリーンショット) が含まれます。プロバイダーが送信速度を制限したときや、プロバイダー側で障害が起きたときは、OneUptime はプロバイダーが指定する時間だけ待ってから再試行します。それ以外の拒否は、プロバイダーの応答とともに通知ログに残ります。

## Amazon SES

:::steps
### 送信者を検証する

[Amazon SES コンソール](https://console.aws.amazon.com/ses/) で送信に使うリージョンを選び、**Identities** で送信元のアドレスまたはそのドメインを検証します。アカウントが SES のサンドボックスにある間は、受信者もそれぞれ検証するか、本番アクセスをリクエストしてください。

### アクセスキーを作成する

OneUptime 用の IAM ユーザーを作成して、検証したアイデンティティに対する `ses:SendEmail` を許可するポリシーを付け、そのユーザーのアクセスキーを作成します。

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

AWS 上のセルフホスト環境では、キーを使わずに、同じポリシーで [サーバーの IAM ロールでサインインする](#サーバーの-iam-ロールでサインインする) こともできます。 プロジェクトの設定でもキーを使わずに、[AWS アカウントの IAM ロールでサインインする](#aws-アカウントの-iam-ロールでサインインする) ことができます。

### Amazon SES のステップを入力する

**認証タイプ** は **アクセスキー** のままにして、**アクセスキー ID** と **シークレットアクセスキー**、そしてアイデンティティを検証した **リージョン** (`us-east-1` など) を入力します。
:::

### サーバーの IAM ロールでサインインする

セルフホスト環境は IAM ロールとして自身のメールを送信でき、OneUptime にアクセスキーは保存されません。AWS 上では AWS がサーバーに与えるロール、それ以外の場所では IAM Roles Anywhere でサインインするロールです。認証情報は数時間で期限切れになり、OneUptime は期限が切れる前に新しいものを取得します。これはサーバー自身のメール専用です。サーバーのロールはプロジェクトのものではなく、サーバー自身の AWS ID だからです。プロジェクトの Amazon SES 設定は、アクセスキーまたは [AWS アカウントの IAM ロール](#aws-アカウントの-iam-ロールでサインインする) でサインインします。

ロールに上記のポリシーを付け、OneUptime をそのロールで実行します。

:::tabs
@tab Amazon EKS
サービスアカウントの IAM ロールを使う場合は、クラスターの OIDC プロバイダーを信頼するポリシーでロールを作成し、Helm チャートにそのロールの ARN を持つサービスアカウントを作成させます。OneUptime の app と worker の Pod はこのアカウントで実行されます。

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

EKS Pod Identity を使う場合は、代わりにロールとそのサービスアカウントの Pod Identity の関連付けを作成し、アノテーションは省きます。
@tab Amazon ECS
ロールを OneUptime のタスク定義の **Task role** に設定します。
@tab Amazon EC2
ロールをインスタンスプロファイルとしてインスタンスにアタッチします。インスタンス上の Docker で OneUptime を実行する場合は、コンテナからアクセスできるように、インスタンスメタデータのホップ制限を 2 に上げます。

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
AWS の外、つまり自社のサーバーや別のクラウドでは、サーバーは IAM Roles Anywhere を通じてロールとしてサインインします。IAM Roles Anywhere は X.509 証明書をロールの認証情報と交換します。IAM Roles Anywhere で、認証局のトラストアンカーとロールのプロファイルを作成します。次に、AWS の認証情報ヘルパー `aws_signing_helper` を、証明書、その秘密鍵、そしてプロファイルがヘルパーを `credential_process` として実行する AWS 設定ファイルと一緒に、同じフォルダーに置きます。

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Docker Compose では、`docker-compose.yml` の隣の `docker-compose.override.yml` で、フォルダーを読み取り専用でマウントし、ファイルとプロファイルを指定します。

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Helm チャートでは、`extraVolumes` と `extraVolumeMounts` で設定、証明書、その鍵を Secret からマウントし、`extraEnv` で `AWS_CONFIG_FILE` と `AWS_PROFILE` を設定し、ヘルパーは OneUptime のイメージをもとに作ったイメージに入れます。Secret に入るのは最大 1 MB です。OneUptime はヘルパーをシェルなしで、フルパスで、最長 30 秒間、自分では変更できない設定ファイルからのみ実行します。書き込める設定ファイルは拒否されます。
:::

次に Admin Dashboard で **Amazon SESを編集** をクリックし、**認証タイプ** として **このサーバーの IAM ロール** を選び、**リージョン** を入力します。保存すると、それまでに保存されていたアクセスキーは削除されます。

OneUptime は AWS SDK と同じ場所を、次の順序で探してサーバーの認証情報を見つけます: 環境の `AWS_ACCESS_KEY_ID` と `AWS_SECRET_ACCESS_KEY`、`AWS_PROFILE`、`AWS_CONFIG_FILE` または `AWS_SHARED_CREDENTIALS_FILE` が指定する AWS プロファイル (そのキー、またはその `credential_process`)、Web ID トークン (`AWS_ROLE_ARN` と `AWS_WEB_IDENTITY_TOKEN_FILE`)、Amazon ECS と EKS Pod Identity のコンテナ認証情報エンドポイント、最後に EC2 のインスタンスメタデータサービス (IMDSv2)。この 3 つのどれも設定されていなければ、OneUptime は AWS 設定ファイルを読みません。

### AWS アカウントの IAM ロールでサインインする

プロジェクトの Amazon SES 設定は、自分の AWS アカウントの IAM ロールでサインインできるため、OneUptime にキーは保存されません。OneUptime は自身の AWS ID と、プロジェクトのメールだけが使う外部 ID でロールにサインインし、各セッションは 1 時間続きます。ロールには上のポリシーと、その外部 ID で OneUptime の AWS アカウントを受け入れる信頼ポリシーを設定します。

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

設定の **Amazon SES** ステップで、**認証タイプ** として **AWS アカウントの IAM ロール** を選びます。**ロール ARN** の下の **AWS でロールを設定** に、プロジェクトの **外部 ID** と、OneUptime のアカウントと ID を入れたこの信頼ポリシーがコピーできる形で表示されます。これでロールを作成し、その **ロール ARN** と **リージョン** を入力してから、設定の行で **テストメールを送信** をクリックします。ロールを保存すると、以前に保存したアクセスキーは削除されます。

OneUptime はロール経由で送信する前にロールを確認し、次のロールには決してサインインしません。

- 信頼ポリシーがプロジェクトの外部 ID を要求しないロール。ARN を知っているどのプロジェクトでも、あなたのアカウント経由でメールを送信できてしまいます。`sts:ExternalId` の条件を追加してテストメールを送信すると、すぐにロールが再確認されます。確認はおよそ 1 日に 1 回行われ、ロールの CloudTrail に `sts:AssumeRole` の `AccessDenied` として記録されます。
- OneUptime 自身の AWS アカウントにあるロール。その信頼ポリシーの内容は問いません。サーバー自身のメールを稼働しているアカウント経由で送信するには、代わりに [サーバーの IAM ロール](#サーバーの-iam-ロールでサインインする) を使います。

外部 ID はプロジェクト固有のもので、秘密ではありません。Cloud Connect の IAM ロールは別の外部 ID を使うため、一方のために作ったロールにもう一方がサインインすることはありません。Cloud Connect のアクセスキーも AWS 認証情報も持たない、自身の AWS ID がないサーバーはロールにサインインできず、ステップにその旨が表示されます。

## SendGrid

SendGrid で **Settings > API Keys** を開いて **Mail Send** のアクセス権を持つキーを作成し、送信元のアドレス (Single Sender Verification) またはそのドメイン (Domain Authentication) を検証します。そのキーを **SendGrid** ステップの **API キー** に入力します。

## Mailgun

Mailgun で `mg.example.com` のような送信ドメインを追加して検証し、そのドメイン用の送信キーを作成するか、アカウントの API キーを使います。**Mailgun** ステップで **API キー** と **ドメイン** を入力し、ドメインを作成した **リージョン** を選びます: Mailgun の EU リージョンのドメインなら `EU`、それ以外なら `US` です。**送信元メールアドレス** は、そのドメインのアドレスでなければなりません。サンドボックスドメインは、承認された受信者にしか送信しません。

## Postmark

Postmark で送信に使うサーバーを開き、その **API Tokens** タブでサーバー API トークンをコピーします。アカウントトークンでは送信できません。それを **Postmark** ステップの **サーバー API トークン** に入力します。**送信元メールアドレス** は、確認済みの送信者署名か、検証済みドメインのアドレスでなければなりません。Postmark がアカウントを承認するまでは、自分のドメインのアドレスにしか送信されません。

## Resend

Resend の **Domains** でドメインを追加して検証し、**API Keys** で送信のアクセス権を持つ API キーを作成します。それを **Resend** ステップの **API キー** に入力し、**送信元メールアドレス** には検証済みドメインのアドレスを使います。Resend 自身のテスト用ドメインは、自分のアドレスにしか送信しません。

## 環境変数でサーバーのメールを設定する

コードからデプロイするセルフホストのサーバーは、手作業の設定なしで、起動したときからメールを送信できます。Terraform など OneUptime をデプロイするツールから、環境変数でメールの設定を指定してください。`GLOBAL_EMAIL_SERVER_TYPE` が設定されると、サーバーは自身のメールを変数が表すとおりに送信します。Admin Dashboard の **設定** から **通知 > メール** を開いた先に保存された設定は使われず、そのページにはこの設定が読み取り専用で、各フィールドを設定する変数とともに表示されます。代わりに Admin Dashboard でメールを設定するには、`GLOBAL_EMAIL_SERVER_TYPE` を空のままにします。プロジェクトの SMTP 設定には影響しません。

| 変数 | Helm の値 | 内容 |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`、`sendgrid`、`amazon-ses`、`mailgun`、`postmark`、`resend` のいずれか。これが設定されたときだけ、OneUptime はほかの変数を読み取ります |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | すべてのメールの送信元アドレス |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | すべてのメールの差出人名。`custom-smtp` と `sendgrid` では必須 |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp`（空のときも同じ）、または OAuth アプリで Microsoft Graph から送信する `microsoft-graph` |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | メールサーバー。例: `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | そのポート。例: `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | 有効な証明書のある暗号化された接続だけで送信する `true`、または `false`（空のときも同じ） |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password`（空のときも同じ）、`oauth`、`none` のいずれか |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | サインインするメールボックス。`oauth` でも使います。パスワードとともに空にすると、サインインせずに送信します |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`、または `email.existingSecret.name` で指定した Secret | そのパスワード |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials`（空のときも同じ）または `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | OAuth アプリのクライアント ID |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`、または `email.existingSecret.name` で指定した Secret | そのクライアントシークレット。`jwt-bearer` では PEM 形式の秘密鍵 |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | そのトークン URL |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | その scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`、または `email.existingSecret.name` で指定した Secret | SendGrid の API キー |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key`（空のときも同じ）、またはサーバーの IAM ロールでサインインする `server-iam-role` |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | アクセスキー ID |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`、または `email.existingSecret.name` で指定した Secret | そのシークレットアクセスキー |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | 送信者を検証したリージョン。例: `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`、または `email.existingSecret.name` で指定した Secret | Mailgun の API キー |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | 送信ドメイン。例: `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us`（空のときも同じ）または `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`、または `email.existingSecret.name` で指定した Secret | Postmark のサーバー API トークン |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`、または `email.existingSecret.name` で指定した Secret | Resend の API キー |

使われるのは、サーバーの種類が読み取る変数だけです。`custom-smtp` では `GLOBAL_EMAIL_SMTP_` の変数、各プロバイダーではそのプロバイダー自身の変数です。設定されたほかの変数は、サーバーのログと Admin Dashboard に未使用として表示されます。

Helm では、values の `email` の下で設定します。Helm がリリースごとに保存する values にパスワードやキーを残さないよう、自分で管理する Secret に入れ、その Secret を `email.existingSecret.name` で指定します。チャートは `email.existingSecret.key` で指定したキーから読み取り、指定がなければ、それぞれの名前のキーから読み取ります。そのキーは `smtpPassword`、`smtpOAuthClientSecret`、`sendgridApiKey`、`amazonSesSecretAccessKey`、`mailgunApiKey`、`postmarkServerToken`、`resendApiKey` です。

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

チャートは、`email.serverType` のないほかの `email` の値、読み取るパスワードやキーのない設定、values と Secret の両方で指定されたパスワードやキー、設定が何も読み取らない Secret を拒否します。Terraform では、同じ値を `helm_release` に設定し、パスワードやキーは機密の値として渡します。

Docker Compose では、`config.env` で `GLOBAL_EMAIL_` の設定を行い、`npm run start` を実行してコンテナーを作り直します。

OneUptime は起動時に変数を読み取ります。数値ではないポートやパスワードの欠落など、いずれかが誤っていると、修正されるまでサーバーはメールを送信しません。どの変数かは、サーバーのログ、Admin Dashboard のメール設定、`/admin/setup` のチェックリストに表示されます。パスワードとキーが表示されることはありません。設定を変更するには、変数を変更して OneUptime を再起動してください。Admin Dashboard では変更できません。

## サーバーが送ったものを確認する

セルフホストのサーバーでは、Admin Dashboard の **設定 > 通知 > メール** の最後に **メールのログ** カードがあります。サーバーが自身の設定で送った、どのプロジェクトにも属さないメール (パスワードのリセット、サインインリンク、招待など) と、送信に失敗したすべてのメール (プロジェクトのメールも含む) が表示されます。宛先、日時、内容、メールサービスの応答がわかります。

- 送信されなかったメールだけを表示するには、**失敗したメールのみ** をオンにします。
- 送信されたプロジェクトのメールは、ここではなくそのプロジェクト自身のログにあります。プロジェクト独自のメールサーバーで送ったメールは、ここには表示されません。
- パスワードのリセットやサインインリンクは持っている人を誰でも中に入れてしまうため、ログにメッセージ本文は保存されません。件名に含まれるリンクは `[link]` として保存されます。
- 読めるのはマスター管理者だけです。各メールは 30 日間保管されます。

## Read bounces and spam complaints

A mail service taking an email is not the email arriving: a mailbox deleted after its owner left bounces it later, and a subscriber who no longer wants status page emails marks one as spam. Point the server's mail service at OneUptime and it reads both:

- The email's row in its project's **Email Log** moves from **Success** to **Delivered**, **Bounced**, with what the recipient's mail server answered, or **Marked as Spam**.
- A bounced address joins **Addresses the mail server refused** on **Settings > Notifications > Emails**, and leaves it once an email to it is delivered.
- **OneUptime Health > Delivery** counts each bounce as an email that was not delivered, with its SMTP reply code.
- The **Bounces and Spam Complaints** card on **Settings > Notifications > Emails** shows the last 24 hours' bounce and complaint rates. OneUptime Health warns when the complaint rate passes 0.1% or the bounce rate reaches 5% (at least five bounces), the rates Amazon SES reviews an account at, and says to fix it at 0.5% and 10%, where SES may pause the account and every email fails.

Only the server's own mail service is read. An email sent through a project's own mail server, through Microsoft Graph, or before this was set up keeps **Success**. A soft bounce, such as a full mailbox, is not read: the mail service tries again.

To set it up, copy the mail service's address from **Event URLs** on the card, such as `https://oneuptime.example.com/api/notification/email/events/sendgrid`, then:

| Mail service | In the mail service | Save under **Edit Email Events** |
| --- | --- | --- |
| Amazon SES | Create an SNS topic, and send the identity's or configuration set's bounce, complaint and delivery notifications to it. Save its ARN here first, then subscribe the address to the topic over HTTPS: OneUptime confirms the subscription. | The topic's ARN, in **Amazon SNS Topic ARNs**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: the address as the Post URL, with Delivered, Bounced and Spam Reports, and **Signed Event Webhook Requests** on. | The **Verification Key** SendGrid shows. |
| Mailgun | **Sending > Webhooks**: the address for Delivered Messages, Permanent Failure and Spam Complaints. | The **HTTP webhook signing key**. |
| Postmark | The server's **Webhooks**: the address with a username and password of your own in it, such as `https://name:password@oneuptime.example.com/...`, for Delivery, Bounce and Spam Complaint. | The same username and password. |
| Resend | **Webhooks**: the address, for `email.delivered`, `email.bounced` and `email.complained`. | The webhook's **Signing Secret**, starting with `whsec_`. |

An event that is not signed with what you saved is refused, and so is every event of a mail service with nothing saved: the server's log says why, once a minute. Mailgun's signing key, Resend's signing secret and the Postmark password are stored encrypted. SendGrid's verification key is a public key, and a topic's ARN is not a secret.

## メールやプローブが止まったときに知らせを受ける

サーバーのメールが動かなくなったとき、グローバルプローブがひとつも報告しなくなったとき、グローバルプローブが遅延したとき (モニターのチェックやネットワークデバイスのポーリングが設定より少ない頻度になったとき)、または App レプリカがプローブに作業を渡さなくなったとき (数分にわたってプローブからの作業の要求のほとんどにビジー状態で応答したとき)、OneUptime はマスター管理者に知らせ、元に戻ったときにもう一度知らせます。プローブがすべてカスタムプローブのサーバーにも、App レプリカのことは知らされます。知らせる先は、同じページの **停止の通知** カードで選びます。

- **マスター管理者のデバイスにプッシュ** は、マスター管理者が OneUptime アプリにサインインしているすべてのデバイスにプッシュ通知を送ります。オフにするまでオンのままです。
- **この番号に SMS を送る** は、サーバー自身の SMS 設定で SMS を送ります。
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

App レプリカについての知らせは、レプリカの名前、プローブに作業を渡さなくなってからの時間、何件のプローブに渡さなかったかを伝えます。再び作業を配るようになったと知らせるのは、30 分間どのレプリカも作業を断らなかったときだけなので、止まったり動いたりを繰り返すレプリカについての知らせは 1 回だけです。管理者ダッシュボードの OneUptime のヘルスは、それらのレプリカを **プローブへの作業の割り当て** に、始まった時刻とともに、あなたのタイムゾーンと時刻の形式で表示します。

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **管理者通知メール** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

OneUptime tells them too, the same way, when a global probe stops reporting while another still reports, and once more when they all report again. The message names the probe, says for how long it has not reported, and how many of its monitors no other probe checks. A global probe counts as stopped once it has not reported for 3 minutes, never for the minutes OneUptime itself was down, and each one is named once when it stops, then once a day while it stays stopped. One that no monitor uses and that stopped more than 30 days ago is not told of at all. OneUptime Health in the Admin Dashboard names each one, with when it last reported, in your time zone and on your clock. See [Diagnosing a Disconnected Probe](/docs/probe/custom-probe#切断されたプローブを調べる).

The server's own SMS, phone calls, push notifications, WhatsApp and Telegram are told of too when they stop going out, never through the one that stopped. A message about SMS or calls gives Twilio's error code and what it means.

A backup that fails, or none made for a week, is told of too, as **Server Setup** in the Admin Dashboard says it, and so is anything else OneUptime Health finds to fix: once two checks have seen it, once a day while it stays, and once it is fixed, with how long it lasted. What a capacity email already told every master admin is not emailed to them again.

Under its choices, the card lists everything it tells, when it last did, and where its next message goes. It says how many devices push reaches, and warns when nobody would be told that email stopped. **Send Test** sends a test through every way chosen, and says what each did.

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

## トラブルシューティング

テストメールが送信されなかった場合は、その理由が表示されます。それ以外のメールについては、**プロジェクト設定 > 通知 > 通知ログ** の **メール** タブを開き、該当する行で **ステータスメッセージを表示** を選んでください。

:::details "Amazon SES needs a verified identity in …"
**送信元メールアドレス** またはそのドメインが、設定で指定したリージョンで検証されていないか、アカウントが SES のサンドボックスにあり、受信者が検証されていません。そのリージョンで検証するか、本番アクセスをリクエストしてください。
:::

:::details "Amazon SES does not recognize the access key" または "did not accept the request's signature"
**アクセスキー ID** と、そのキーが IAM で有効になっていること、**シークレットアクセスキー** がそのキーと一緒に作成されたものであることを確認してください。サーバーの時計がずれている場合も、署名は拒否されます。
:::

:::details "The access key may not send with Amazon SES"
IAM ユーザーのポリシーで、アイデンティティに対する `ses:SendEmail` が許可されていません。上記のポリシーを追加してください。
:::

:::details "This server has no AWS credentials"
サーバーは IAM ロールでサインインしますが、AWS が認証情報を与えていません。[サーバーの IAM ロールでサインインする](#サーバーの-iam-ロールでサインインする) のとおりにロールで実行してから、OneUptime の Pod またはタスクを再起動してください。Pod は起動時にロールの設定を受け取ります。Amazon EC2 上の Docker では、インスタンスメタデータのホップ制限が低すぎる場合もメッセージに示されます。
:::

:::details "This server's IAM role may not send with Amazon SES" または "did not let this server assume the role"
ロールのポリシーで、アイデンティティに対する `ses:SendEmail` が許可されていません。上記のポリシーを追加してください。または Amazon EKS では、ロールの信頼ポリシーで、クラスターの OIDC プロバイダーと OneUptime のサービスアカウントに対する `sts:AssumeRoleWithWebIdentity` が許可されていません。
:::

:::details "This role lets OneUptime sign in without this config's external ID" または "This role is in this OneUptime's own AWS account"
[AWS アカウントの IAM ロールでサインインする](#aws-アカウントの-iam-ロールでサインインする) のとおり、OneUptime はこのロール経由では送信しません。設定の **AWS でロールを設定** に表示される `sts:ExternalId` の条件をロールの信頼ポリシーに追加するか、自分の AWS アカウントにロールを作成してから、テストメールを送信してください。
:::

:::details "Mailgun has no domain … in its US region"
ドメインが、設定で送信先にしているリージョンにありません。**ドメイン** を確認し、ドメインを EU リージョンで作成した場合は **リージョン** を `EU` に設定します。
:::

:::details "is not a confirmed sender signature in Postmark" または "is not a verified domain in Resend"
プロバイダーのダッシュボードで、**送信元メールアドレス** を送信者として確認するか、そのドメインを検証してください。
:::

:::details "did not accept the API key" または "did not accept the server API token"
設定のキーを確認してください: SendGrid のキーには Mail Send のアクセス権が必要で、Mailgun の送信キーはそのドメインでしか使えません。Postmark にはサーバーのトークンが必要で、Resend のキーには送信のアクセス権が必要です。
:::

## 次のステップ

:::cards
- [SMTP](/docs/emails/smtp): 代わりに自分のメールサーバーや Microsoft 365 から送信します。
- [購読者とお知らせ](/docs/status-pages/subscribers): プロジェクトの SMTP 設定を使って、ステータスページの購読者にメールを送ります。
:::
