# SMTP

OneUptime のメールを自分のメールサーバーから送信します。プロジェクトは、そのステータスページがメールを送るための SMTP 設定を追加でき、セルフホストのインストールでは、OneUptime がそれ以外のすべてを送るサーバーを設定します。どちらも 3 つのサインイン方法に対応しています。

- **ユーザー名とパスワード**: 従来の SMTP 認証。
- **OAuth 2.0**: 基本認証がオフになっていることの多い Microsoft 365 と Google Workspace 向け。
- **なし**: 認証を必要としないリレーサーバー向け。

メールサーバーではなく Amazon SES、SendGrid、Mailgun、Postmark、Resend から送信するには、[メールプロバイダー](/docs/emails/email-providers) を参照してください。

```mermaid title="どのメールサーバーが何を送るか"
flowchart TB
    SP["ステータスページの<br/>メール"] --> Q{"ページにカスタム<br/>SMTP 設定が<br/>選ばれている?"}
    Q -->|"はい"| P["プロジェクトの<br/>SMTP 設定"]
    Q -->|"いいえ"| D["OneUptime 自身の<br/>メールサーバー"]
    E["OneUptime の<br/>その他のメール"] --> D
```

セルフホストのインストールでは、OneUptime 自身のメールサーバーは Admin Dashboard で設定したものです。ステータスページは、自身の **購読者設定** ページにある **カスタム SMTP** カードで SMTP 設定を選びます。

:::cards
- [メールサーバーを追加する](#smtp-サーバーを追加する): いくつかのステップ。それ以外はすべて折りたたまれています。
- [Microsoft 365](#microsoft-365-の設定): Entra のアプリ登録を使った OAuth。
- [Google Workspace](#google-workspace-の設定): サービスアカウントを使った OAuth。
- [トラブルシューティング](#トラブルシューティング): よくあるエラーとその意味。
:::

## SMTP サーバーを追加する

プロジェクトのメールサーバーは、**プロジェクト設定 > 通知 > 通知チャネル** の **その他の設定** にある **カスタム SMTP 設定** カードで追加します。セルフホストのインストールでは、OneUptime 自身が送信に使うサーバーを **Admin Dashboard > 設定 > 通知 > メール** の **カスタムメールとSMTP設定** カードで設定します。どちらのフォームもサーバーと送信者を尋ねますが、プロジェクトのフォームでは最初に **プロバイダー** を尋ねられます。

:::steps
### フォームを開く

:::tabs
@tab プロジェクト
**プロジェクト設定 > 通知 > 通知チャネル** で **その他の設定** を開き、**カスタム SMTP 設定** カードで **SMTP 設定を作成** をクリックします。
@tab セルフホストのインスタンス
Admin Dashboard で **設定** を開き、サイドメニューの **通知 > メール** を開きます (**通知** は最初は折りたたまれています)。**メールサーバー設定** カードで **サーバーを編集** をクリックし、**メールサーバーの種類** を `Custom SMTP` に設定します。次に、その下に表示される **カスタムメールとSMTP設定** カードで **SMTP設定を編集** をクリックします。
:::

### プロバイダーを選ぶ

プロジェクトのフォームは **プロバイダー** ステップから始まります。**名前** を入力し、メールサーバーから送信する場合は **SMTP サーバー** を選んだままにします。代わりに Microsoft Graph や [メールプロバイダー](/docs/emails/email-providers) から送信するには、ここで選びます。チーム向けのメモである **説明** は、**その他の項目** に折りたたまれています。インスタンスのフォームには **プロバイダー** ステップはありません。

### サーバーのステップを入力する

**サーバー** ステップで、**ホスト名**、**ポート** (新しいプロジェクトの設定は `587` から始まります)、**ユーザー名**、**パスワード** を入力します。

### その他の項目を確認する

サーバーのその他の設定は、**サーバー** ステップの最後にある **その他の項目** に折りたたまれています。折りたたまれている間は、見出しにメールの送信方法が表示されます。たとえば「メールは SMTP で送信され、ユーザー名とパスワードでサインインします。TLS は必須です。」のように表示されます。下の表にある設定を変更する必要があるときだけ開いてください。プロジェクトのフォームでは、OAuth の項目は **サーバー** の後にある専用の **OAuth** ステップにあります。

### 送信者のステップを入力する

**送信者** ステップで、メールの送り主となる **送信元メールアドレス** と **差出人名** を入力します。そのアドレスからの送信を、サーバーが許可している必要があります。

### 保存してテストメールを送る

設定を保存します。プロジェクトの設定を保存すると、その行の **テストメールを送信** で動作を確認できます。これには SMTP 設定を追加する権限が必要です: **プロジェクト所有者**、**プロジェクト管理者**、またはカスタムロールの **Create SMTP Config** と **Read SMTP Config** です。OneUptime Cloud では、設定の追加と同じく **Growth** プランも必要です。それ以外のユーザーにはボタンがロックされ、ツールチップに必要なものが表示されます。プロジェクトの設定に保存された認証情報は、入力されたときのサーバーにのみ送信されます。ホスト名、ポート、トークン URL を変更すると、もう一度入力を求められます。プロジェクトの設定が保持するのは、サインインに使う認証情報だけです。別のプロバイダーや別のサインイン方法を選ぶと、それまで保存されていた認証情報は削除されます。

テストでは送信先の **メール** アドレスを尋ねられます。最初は自分のアドレスが入っています。メッセージが届くことを確認してください。
:::

**その他の項目** にある設定は次のとおりです。

| 項目 | 内容 |
| --- | --- |
| **トランスポート** | `SMTP` (既定値)、または SMTP AUTH がオフになっている Microsoft 365 テナント向けの `Microsoft Graph`。Microsoft Graph を選ぶと、ホスト名、ポート、ユーザー名、パスワードが非表示になり、OAuth の項目が表示されます。インスタンスのフォームのみ。プロジェクトでは代わりに **プロバイダー** を選びます。 |
| **TLS を必須にする** | 新しいプロジェクトの設定ではオン。有効な証明書を持つ暗号化された接続でのみメールを送信します。オフの場合、証明書は確認されません。ポート 465 は常に暗号化されます。オフの場合、ほかのポートのメールはサーバーが対応しているときだけ暗号化されます。 |
| **認証タイプ** | `Username and Password` (既定値)、`OAuth`、またはサインイン不要のリレー向けの `None`。 |
| **OAuth の項目** | **OAuth プロバイダータイプ**、**OAuth クライアント ID**、**OAuth クライアントシークレット**、**OAuth トークン URL**、**OAuth スコープ**。OAuth または Microsoft Graph を選ぶと表示されます。プロジェクトのフォームでは **OAuth** ステップで尋ねられます。 |
| **説明** | チーム向けのメモ (プロジェクトの設定のみ)。**プロバイダー** ステップにあります。 |

**Microsoft Graph.** プロジェクトのフォームでは **プロバイダー** として `Microsoft Graph` を選び、インスタンスのフォームでは **その他の項目** を開いて **トランスポート** を `Microsoft Graph` に設定します。次に、**Mail.Send** アプリケーション権限を持つ Azure アプリの情報を入力します: クライアント ID とクライアントシークレット、トークン URL `https://login.microsoftonline.com/<tenant-id>/oauth2/v2.0/token`、スコープ `https://graph.microsoft.com/.default` です。メールは **送信元メールアドレス** のメールボックスから送信されます。これはテナント内のライセンスのあるメールボックスでなければなりません。

**Terraform.** プロジェクトの SMTP 設定は [Terraform プロバイダー](/docs/terraform/index) の `oneuptime_smtp_config` リソースでもあります。パスワード、OAuth クライアントシークレット、メールプロバイダーのキーは機密の値なので、プラン、ログ、出力に表示されることはありません。これらは書き込み専用でもあります。OneUptime は暗号化して保存し、返すことはないため、Terraform は設定した値を保持し、Terraform の外で変更されたキーはプランに表示されません。古いプロバイダーは設定を読み取るときにまだこれらを要求し、拒否されます。`terraform init -upgrade` を実行してください。ステータスページの `smtp_config_id` には、設定の `id` を指定します。

> [!NOTE]
> OneUptime Cloud では、プロジェクトのメールサーバーはインターネットから到達できる必要があります。プライベートまたは内部のアドレスに解決されるホストは拒否されます。セルフホストのインストールでは、`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` が `true` でない限りプライベートアドレスは許可されますが、ループバックとリンクローカルのアドレスは常に拒否されます。インスタンス自身のメールサーバーは、このようにはチェックされません。

## OAuth 2.0 認証

OAuth 2.0 を使うと、OneUptime はパスワードなしでメールサーバーにサインインできます。企業向けのメールサービスでは、これを求めることが増えています。OneUptime は 2 種類の OAuth グラントタイプに対応しています。

- **Client Credentials**: Microsoft 365 とほとんどの OAuth プロバイダーで使われます。
- **JWT Bearer**: Google Workspace のサービスアカウントで使われます。

```mermaid title="OneUptime が OAuth でサインインする流れ"
sequenceDiagram
    participant O as OneUptime
    participant T as トークン URL
    participant M as メールサーバー
    O->>T: アクセストークンを要求する
    T-->>O: アクセストークン
    Note over O: キャッシュされ、<br/>期限切れ前に更新される
    O->>M: トークンでサインインする
    O->>M: メールを送信する
```

**認証タイプ** は、フォームのサーバーのステップにある **その他の項目** の下にあります。OAuth の項目も、インスタンスのフォームでは同じ場所にあり、プロジェクトのフォームでは **OAuth** ステップにあります。OAuth でサインインするには、次を入力します。

| 項目 | 説明 |
| --- | --- |
| **ホスト名** | SMTP サーバーのアドレス |
| **ポート** | SMTP ポート (通常は STARTTLS なら 587、暗黙的 TLS なら 465) |
| **ユーザー名** | 送信するメールボックスのメールアドレス |
| **認証タイプ** | `OAuth` |
| **OAuth プロバイダータイプ** | Microsoft 365 なら `Client Credentials`、Google Workspace なら `JWT Bearer` |
| **OAuth クライアント ID** | OAuth プロバイダーのアプリケーション (クライアント) ID (Google の場合はサービスアカウントのメールアドレス) |
| **OAuth クライアントシークレット** | OAuth プロバイダーのクライアントシークレット (Google の場合は秘密鍵) |
| **OAuth トークン URL** | プロバイダーの OAuth トークンエンドポイント |
| **OAuth スコープ** | SMTP へのアクセスを許可する OAuth スコープ |

OneUptime は OAuth トークンをキャッシュし、期限が切れる前に自動で更新します。

## Microsoft 365 の設定

Microsoft 365 (Exchange Online) で OAuth を使うには、Microsoft Entra でアプリケーションを登録し、SMTP でメールを送信する権限を与え、送信に使うメールボックスへのアクセスを許可します。

:::steps
### Microsoft Entra でアプリケーションを登録する

1. [Microsoft Entra 管理センター](https://entra.microsoft.com) にサインインします。
2. **Identity** > **Applications** > **App registrations** に移動し、**New registration** をクリックします。
3. 名前 (たとえば「OneUptime SMTP」) を入力し、「Accounts in this organizational directory only」を選び、**Redirect URI** は空欄のままにします。
4. **Register** をクリックします。

**Overview** ページで、**Application (client) ID** (クライアント ID) と **Directory (tenant) ID** (トークン URL 用) を控えておきます。

### クライアントシークレットを作成する

1. アプリの登録で **Certificates & secrets** に移動し、**New client secret** をクリックします。
2. 説明を追加し、有効期限を選んで **Add** をクリックします。
3. **シークレットの値はすぐにコピーしてください**: 二度と表示されません。

### SMTP の権限を追加する

1. **API permissions** に移動し、**Add a permission** をクリックします。
2. **APIs my organization uses** を選び、**Office 365 Exchange Online** を検索して選びます。
3. **Application permissions** を選び、**SMTP.SendAsApp** にチェックを入れて **Add permissions** をクリックします。
4. **Grant admin consent for [your organization]** をクリックします (管理者権限が必要です)。

### Exchange Online でサービスプリンシパルを登録する

アプリケーションがメールを送信できるようにするには、Exchange Online でそのサービスプリンシパルを登録し、送信に使うメールボックスへのアクセス権を与えます。

```powershell
# Install and load the Exchange Online module, then connect
Install-Module -Name ExchangeOnlineManagement -Force
Import-Module ExchangeOnlineManagement
Connect-ExchangeOnline -Organization <your-tenant-id>

# Register the service principal. Use the Object ID from
# Microsoft Entra > Enterprise Applications > your app (not App Registrations)
New-ServicePrincipal -AppId <application-client-id> -ObjectId <enterprise-app-object-id>

# Give the service principal access to the sending mailbox
Add-MailboxPermission -Identity "sender@yourdomain.com" -User <service-principal-id> -AccessRights FullAccess
```

> [!IMPORTANT]
> `Add-RecipientPermission` ではなく `Add-MailboxPermission` を使ってください。`Add-RecipientPermission` は受信者に対する `SendAs` しか付与しないため、サービスプリンシパルが OAuth で SMTP からメールを送信するには不十分で、送信は認証エラーまたは権限エラーで失敗します。

### OneUptime で SMTP 設定を作成する

次の設定で SMTP 設定を作成または編集します。`<tenant-id>` は **Directory (tenant) ID** に置き換えます。

| 項目 | 値 |
| --- | --- |
| ホスト名 | `smtp.office365.com` |
| ポート | `587` |
| ユーザー名 | 権限を付与したメールアドレス (例: `sender@yourdomain.com`) |
| 認証タイプ | `OAuth` |
| OAuth プロバイダータイプ | `Client Credentials` |
| OAuth クライアント ID | **Application (client) ID** |
| OAuth クライアントシークレット | クライアントシークレットの値 |
| OAuth トークン URL | `https://login.microsoftonline.com/<tenant-id>/oauth2/v2.0/token` |
| OAuth スコープ | `https://outlook.office365.com/.default` |
| 送信元メールアドレス | ユーザー名と同じ |
| TLS を必須にする | オン |

その後、**テストメールを送信** で確認します。
:::

## Google Workspace の設定

Google Workspace には、ドメイン全体の委任を持つ **サービスアカウント** が必要です。サービスアカウントは、ドメイン内のユーザーに代わってメールを送信します。Google の SMTP サーバーは、Gmail 向けの単純な client credentials フローには対応していません。

### Google Workspace を始める前に

- Google Workspace アカウント。個人用の Gmail アカウントでは使えません。
- Google Workspace 管理コンソールへの特権管理者のアクセス。
- Google Cloud Console へのアクセス。

:::steps
### Google Cloud プロジェクトを作成する

1. [Google Cloud Console](https://console.cloud.google.com) に移動します。
2. プロジェクトの選択メニューをクリックし、**New Project** を選びます。
3. プロジェクト名を入力して **Create** をクリックし、新しいプロジェクトを選びます。

### Gmail API を有効にする

1. **APIs & Services** > **Library** に移動します。
2. 「Gmail API」を検索し、**Gmail API** をクリックしてから **Enable** をクリックします。

### サービスアカウントを作成する

1. **APIs & Services** > **Credentials** に移動します。
2. **Create Credentials** > **Service account** をクリックします。
3. 名前と説明を入力して **Create and Continue** をクリックし、任意の手順は飛ばして **Done** をクリックします。

### サービスアカウントの鍵を作成する

1. 作成したサービスアカウントをクリックし、**Keys** タブに移動します。
2. **Add Key** > **Create new key** をクリックし、**JSON** を選んで **Create** をクリックします。
3. ダウンロードした JSON ファイルは安全に保管してください。その `client_email` が OAuth のクライアント ID、`private_key` が OAuth のクライアントシークレットです。

### ドメイン全体の委任を有効にする

1. サービスアカウントの詳細で **Show Advanced Settings** をクリックします。
2. 数字の **Client ID** を控えておきます。
3. **Enable Google Workspace Domain-wide Delegation** にチェックを入れ、**Save** をクリックします。

### Google Workspace 管理コンソールでサービスアカウントを承認する

1. [Google Workspace 管理コンソール](https://admin.google.com) にサインインします。
2. **Security** > **Access and data control** > **API Controls** に移動し、**Manage Domain Wide Delegation** をクリックします。
3. **Add new** をクリックし、前の手順で控えた数字の **Client ID** を入力し、**OAuth Scopes** に `https://mail.google.com/` を入力します。
4. **Authorize** をクリックします。

委任が有効になるまで、数分から最長 24 時間かかることがあります。

### Google Workspace 用の SMTP 設定を作成する

次の設定で SMTP 設定を作成または編集します。

| 項目 | 値 |
| --- | --- |
| ホスト名 | `smtp.gmail.com` |
| ポート | `587` |
| ユーザー名 | 送信元にする Google Workspace のメールアドレス (例: `notifications@yourdomain.com`)。サービスアカウントはこのユーザーになりすまして送信します。 |
| 認証タイプ | `OAuth` |
| OAuth プロバイダータイプ | `JWT Bearer` |
| OAuth クライアント ID | サービスアカウントの JSON にある `client_email` (例: `your-service@your-project.iam.gserviceaccount.com`) |
| OAuth クライアントシークレット | サービスアカウントの JSON にある `private_key` (`-----BEGIN PRIVATE KEY-----` と `-----END PRIVATE KEY-----` を含む鍵全体) |
| OAuth トークン URL | `https://oauth2.googleapis.com/token` |
| OAuth スコープ | `https://mail.google.com/` |
| 送信元メールアドレス | ユーザー名と同じ |
| TLS を必須にする | オン |

その後、**テストメールを送信** で確認します。
:::

> [!IMPORTANT]
> Google (JWT Bearer) の場合、**OAuth クライアント ID** は数字の `client_id` ではなく、**サービスアカウントのメールアドレス** (`client_email`) です。サービスアカウントは **ユーザー名** のユーザーになりすましてメールを送信します。

## トラブルシューティング

### Microsoft 365 のエラー

| 問題 | 解決策 |
| --- | --- |
| "Authentication unsuccessful" | サービスプリンシパルが Exchange に登録され、メールボックスの権限を持っていることを確認します |
| "AADSTS700016: Application not found" | クライアント ID が正しく、アプリがテナントに存在することを確認します |
| "AADSTS7000215: Invalid client secret" | 新しいクライアントシークレットを作成します。古いものが期限切れになっている可能性があります |
| "The mailbox is not enabled for this operation" | `Add-MailboxPermission` を実行して、メールボックスへのアクセス権を付与します |

### Google Workspace のエラー

| 問題 | 解決策 |
| --- | --- |
| "invalid_grant" | ドメイン全体の委任が正しく設定され、反映済みであることを確認します |
| "unauthorized_client" | クライアント ID が Google Workspace 管理コンソールで承認されていることを確認します |
| "access_denied" | スコープ `https://mail.google.com/` が承認されていることを確認します |
| "Domain policy has disabled third-party Drive apps" | Google Workspace の管理画面で、Security > API Controls から API アクセスを有効にします |

### その他の問題

:::details "The SMTP server did not take the test email."
ユーザー名とパスワードでサインインするサーバー、またはサインインしないサーバーがメールを受け付けないときに、**テストメールを送信** にこのメッセージが表示されます。**ホスト名**、**ポート**、**ユーザー名**、**パスワード** を確認してください。サーバーが TLS に対応していない場合や、証明書がホスト名に対して有効でない場合は、**その他の項目** で **TLS を必須にする** をオフにしてもう一度試します。サーバー自身の応答は、メッセージの下の **詳細** にあります。
:::

:::details "The OAuth sign-in to the mail server failed, so the test email was not sent."
OAuth でのサインインに失敗しました。プロバイダーが返したエラーは、メッセージの下の **詳細** にあります。**OAuth クライアント ID**、**OAuth クライアントシークレット**、**OAuth トークン URL**、**OAuth スコープ** を確認し、アプリケーションに上記の権限があること、管理者の同意が付与されていることを確認してください。Microsoft 365 テナントで SMTP AUTH がオフになっている場合は、代わりに **トランスポート** を `Microsoft Graph` に設定します。
:::

:::details "Microsoft Graph did not take the test email."
**トランスポート** が `Microsoft Graph` の設定で、Graph がメールを受け付けないときにこのメッセージが表示され、Microsoft 自身のエラーは **詳細** に示されます。アプリに管理者の同意付きの **Mail.Send** アプリケーション権限があること、**OAuth スコープ** が `https://graph.microsoft.com/.default` であること、**送信元メールアドレス** がテナント内のライセンスのあるメールボックスであることを確認してください。
:::

:::details "SMTP server host … could not be reached"
OneUptime がプロジェクトのメールサーバーへの接続を拒否しました。OneUptime Cloud では、名前解決できないホスト名、またはプライベート、ループバック、リンクローカルのアドレスに解決されるホスト名は、このメッセージで拒否されます。どの場合かはメッセージには示されません。メールサーバーの公開ホスト名を使ってください。セルフホストのインストールや、IP アドレスで指定したメールサーバーの場合は、代わりに理由がメッセージに示されます。**テストメールを送信** は、このメッセージをメッセージの下の **詳細** に表示します。
:::

:::details テストメールが届かない
**送信元メールアドレス** を確認してください。そのアドレスからの送信を、サーバーが許可している必要があります。次に、受信者の迷惑メールフォルダーと、メールサーバーのログで送信の試行を確認します。
:::

## セキュリティのベストプラクティス

- **シークレットを定期的にローテーションする。** クライアントシークレットが期限切れになる前に置き換えるよう、リマインダーを設定します。
- **専用の認証情報を使う。** 他のアプリケーションと共有せず、OneUptime 専用の認証情報を作成します。
- **最小限の権限を与える。** 送信に必要なものだけを付与します: Microsoft では **SMTP.SendAsApp**、Google ではスコープ `https://mail.google.com/` です。
- **使用状況を監視する。** メールのログと OAuth アプリケーションのサインインに、普段と違う動きがないか確認します。
- **シークレットを安全に保管する。** クライアントシークレットをバージョン管理にコミットしないでください。

## 参考資料

- Microsoft: [Authenticate an IMAP, POP or SMTP connection using OAuth](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth)
- Microsoft: [Register an application with Microsoft identity platform](https://learn.microsoft.com/en-us/azure/active-directory/develop/quickstart-register-app)
- Google: [Using OAuth 2.0 for Server to Server Applications](https://developers.google.com/identity/protocols/oauth2/service-account)
- Google: [Gmail API Documentation](https://developers.google.com/gmail/api)
- Google: [XOAUTH2 Protocol](https://developers.google.com/gmail/imap/xoauth2-protocol)

## 次のステップ

:::cards
- [メールプロバイダー](/docs/emails/email-providers): 代わりに Amazon SES、SendGrid、Mailgun、Postmark、Resend から送信します。
- [通知のまとめ](/docs/emails/notification-rollup): 所有者宛てのメールが集中したときに OneUptime がどうまとめるか。
- [購読者とお知らせ](/docs/status-pages/subscribers): プロジェクトの SMTP 設定を使って、ステータスページの購読者にメールを送ります。
:::
