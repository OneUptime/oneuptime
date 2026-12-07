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

## バウンスと迷惑メールの報告を読み取る

メールサービスがメールを受け付けても、メールが届いたとは限りません: 持ち主が去った後に削除されたメールボックスは後からそのメールをバウンスし、ステータスページのメールをもう望まない購読者はメールを迷惑メールとして報告します。サーバーのメールサービスを OneUptime に向けると、OneUptime はその両方を読み取ります:

- プロジェクトの **メールのログ** にあるそのメールの行が、 **成功** から、 **配信済み** 、受信者のメールサーバーの応答付きの **バウンス** 、または **迷惑メールとして報告済み** に変わります。
- バウンスしたアドレスは **設定 > 通知 > メール** の **メールサーバーが拒否したアドレス** に加わり、そのアドレスへのメールが配信されると外れます。
- **OneUptime のヘルス > 配信** は、各バウンスを配信されなかったメールとして、その SMTP の応答コードとともに数えます。
- **設定 > 通知 > メール** の **バウンスと迷惑メールの報告** カードには、過去 24 時間のバウンス率と苦情率が表示されます。OneUptime のヘルスは、Amazon SES がアカウントを審査する率である、苦情率が 0.1% を超えたときか、バウンス率が 5% (バウンスが五件以上) に達したときに警告し、SES がアカウントを一時停止してすべてのメールが失敗するおそれのある 0.5% と 10% では、直すよう求めます。

読み取るのはサーバー自身のメールサービスだけです。プロジェクト独自のメールサーバーや Microsoft Graph を通して送ったメールと、これを設定する前に送ったメールは、 **成功** のままです。メールボックスがいっぱいのときなどのソフトバウンスは読み取りません: メールサービスが再試行します。

設定するには、カードの **イベントの URL** からメールサービスのアドレス (たとえば `https://oneuptime.example.com/api/notification/email/events/sendgrid`) をコピーしてから、次のようにします:

| メールサービス | メールサービス側で | **メールイベントを編集** で保存するもの |
| --- | --- | --- |
| Amazon SES | SNS トピックを作成し、ID または構成セットのバウンス、苦情、配信の通知をそこに送ります。先にその ARN をここに保存してから、HTTPS でアドレスをトピックにサブスクライブします: OneUptime がサブスクリプションを確認します。 | トピックの ARN を **Amazon SNS トピックの ARN** に。 |
| SendGrid | **Settings > Mail Settings > Event Webhook**: アドレスを Post URL にして Delivered、Bounced、Spam Reports を選び、 **Signed Event Webhook Requests** をオンにします。 | SendGrid が表示する **Verification Key**。 |
| Mailgun | **Sending > Webhooks**: Delivered Messages、Permanent Failure、Spam Complaints にアドレスを設定します。 | **HTTP webhook signing key**。 |
| Postmark | サーバーの **Webhooks**: 独自のユーザー名とパスワードを含めたアドレス (たとえば `https://name:password@oneuptime.example.com/...`) を、Delivery、Bounce、Spam Complaint に設定します。 | 同じユーザー名とパスワード。 |
| Resend | **Webhooks**: `email.delivered`、`email.bounced`、`email.complained` にアドレスを設定します。 | `whsec_` で始まる、Webhook の **Signing Secret**。 |

保存した内容で署名されていないイベントは拒否され、何も保存していないメールサービスのイベントもすべて拒否されます: その理由は、サーバーのログに一分に一回記録されます。Mailgun の署名キー、Resend の署名シークレット、Postmark のパスワードは暗号化して保存されます。SendGrid の検証キーは公開鍵で、トピックの ARN はシークレットではありません。

## メールやプローブが止まったときに知らせを受ける

サーバーのメールが動かなくなったとき、グローバルプローブがひとつも報告しなくなったとき、グローバルプローブが遅延したとき (モニターのチェックやネットワークデバイスのポーリングが設定より少ない頻度になったとき)、または App レプリカがプローブに作業を渡さなくなったとき (数分にわたってプローブからの作業の要求のほとんどにビジー状態で応答したとき)、OneUptime はマスター管理者に知らせ、元に戻ったときにもう一度知らせます。プローブがすべてカスタムプローブのサーバーにも、App レプリカのことは知らされます。知らせる先は、同じページの **停止の通知** カードで選びます。

- **マスター管理者のデバイスにプッシュ** は、マスター管理者が OneUptime アプリにサインインしているすべてのデバイスにプッシュ通知を送ります。オフにするまでオンのままです。
- **この番号に SMS を送る** は、サーバー自身の SMS 設定で SMS を送ります。
- **管理者通知メール** には、メール自体のこと以外のすべてが知らされます。
- これらのどれもメッセージを受け取らない場合（プッシュがまだどのデバイスにも届かない新しいサーバーなど）は、メールについての知らせでない限り、各マスター管理者自身のメールアドレスに届きます。

メッセージが止まったチャネルを通ることはないため、メールについての知らせがメールで届くことはなく、サーバーが今送信できないチャネルを通ることもありません。再び動くようになったことは、OneUptime の次の確認で、5 分以内に知らされます。それ以外の変化は、同じものについての最後のメッセージから 1 時間たつまで待ち、壊れたままのものは 1 日に 1 回、どのくらい続いているかとともに知らされます。プロジェクトのメンバーに知らされることはありません。

App レプリカについての知らせは、レプリカの名前、プローブに作業を渡さなくなってからの時間、何件のプローブに渡さなかったかを伝えます。再び作業を配るようになったと知らせるのは、30 分間どのレプリカも作業を断らなかったときだけなので、止まったり動いたりを繰り返すレプリカについての知らせは 1 回だけです。管理者ダッシュボードの OneUptime のヘルスは、それらのレプリカを **プローブへの作業の割り当て** に、始まった時刻とともに、あなたのタイムゾーンと時刻の形式で表示します。

オンになっている [カスタム通知チャネル](/docs/self-hosted/custom-notification-channels#チャネルが配信しなくなったとき) が呼び出しを配信しなくなった場合も、 **管理者通知メール** を含めて知らされ、チャネルが再び配信するようになるともう一度知らされます。メッセージにはチャネルとその理由（HTTP 503 など）が示され、URL が示されることはありません。

グローバル Runner のハートビートが止まったときも、OneUptime は同じように知らせます。メッセージには、オフラインになった Runner の名前かその数と、Runbook のステップがまだほかのグローバル Runner で実行されるかどうかが示されます。グローバル Runner は、5 分間ハートビートがないとオフラインと見なされ（OneUptime 自体が停止していた時間は数えません）、再びハートビートすると復帰と見なされます。復帰はオフラインになってから早くても 6 分後なので、止まったり動いたりを繰り返す Runner について知らされるのは 1 回だけです。 [グローバル Runner のハートビートが止まったとき](/docs/runbooks/agents#グローバル-runner-のハートビートが止まったとき) を参照してください。

別のグローバルプローブがまだ報告している間に、あるグローバルプローブが報告しなくなったときも、OneUptime は同じように知らせ、すべてが再び報告するようになったときにもう一度知らせます。メッセージにはプローブの名前と、報告していない時間と、そのモニターのうちほかのどのプローブもチェックしていないものの数が示されます。グローバルプローブは、3 分間報告がないと停止したと見なされ (OneUptime 自体が止まっていた時間は数えません)、それぞれが停止したときに一度、停止している間は一日に一回知らされます。どのモニターも使っておらず、30 日より前に停止したものは、まったく知らされません。Admin Dashboard の OneUptime のヘルスは、それぞれを最後に報告した日時とともに、あなたのタイムゾーンと時刻の表示形式で示します。[切断されたプローブを調べる](/docs/probe/custom-probe#切断されたプローブを調べる) を参照してください。

サーバー自身の SMS、電話、プッシュ通知、WhatsApp、Telegram が送信されなくなったときも、止まったものを通さずに知らされます。SMS や通話についての知らせには、Twilio のエラーコードとその意味が示されます。

バックアップが失敗したときや、1 週間バックアップが作られていないときも、Admin Dashboard の **サーバーの設定** の表示どおりに知らされます。OneUptime のヘルスが見つけたそのほかの直すべきものも同様で、2 回のチェックで確認されたとき、残っている間は 1 日に 1 回、直ったときにどのくらい続いたかとともに知らされます。容量のメールですでにすべてのマスター管理者に知らせた内容が、もう一度メールで送られることはありません。

カードの選択肢の下には、知らせるすべてのもの、最後に知らせた日時、次のメッセージの送り先が一覧表示されます。プッシュが届くデバイスの数が表示され、メールが止まったことを誰にも知らせられない場合は警告が出ます。 **テストを送信** は、選んだすべての方法でテストを送り、それぞれの結果を表示します。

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
