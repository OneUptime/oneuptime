# ハードニングガイド

規制のあるネットワークやエアギャップ環境のネットワーク向けに、セルフホストの OneUptime を堅牢化します: コンテナーを必要最小限の権限で動かし、トラフィックを自分の境界の内側に保ち、セキュリティ審査が求める制御をオンにします。各セクションは、それを行う設定を示します。

OneUptime 用の DISA STIG はありません。このガイドは、STIG と SRG の審査が Kubernetes 上のアプリケーションに一般的に求めることに従い、要件を満たすのが OneUptime ではなく自分のプラットフォームである場合はそう示します。認可に何が必要かは、審査担当者が判断します。

:::cards
- [最小権限](#コンテナーを最小権限で動かす): 各コンテナーにできること、そしてどのコンテナーがなぜより多くのことをできるか。
- [ネットワーク](#トラフィックを境界の内側に保つ): 自ら外部へ接続しないことと、ネットワークポリシー。
- [ID 管理](#サインインする人を管理する): 全員のシングルサインオン、二要素認証、セッションの制限。
- [FIPS 140](#暗号と-fips-140): OneUptime のイメージが使うものと、検証済みモジュールを置く場所。
:::

## コンテナーを最小権限で動かす

Helm チャートは、何も設定しなくても、各コンテナーに必要なものだけを与えます。OneUptime のサービスは UID 1000 で、Ingress ゲートウェイは nginx 自身のユーザーで、プローブは UID 65532 で動きます。いずれも root では動かず、動作中に権限を増やすことも、Kubernetes API のトークンを持つこともありません。seccomp プロファイル `RuntimeDefault` のもとで、書き込みのできないルートファイルシステム上で動きます。

いくつかのコンテナーは、意図的により多くのものを保持します:

| コンテナー | 保持するもの | 理由 |
| --- | --- | --- |
| PostgreSQL と ClickHouse | root で起動し、その後自身のユーザーに切り替わります。 | インストールにすでにあるデータをそのユーザーに渡すためです。 |
| プローブ | ケーパビリティ `NET_RAW` と `NET_BIND_SERVICE` | ping の送信と、1024 未満のポートでの受信のためです。 |
| グローバル Runner | ユーザーを切り替える権利 | 各ステップをそれぞれのユーザーで実行するためです。 |

Pod Security の `restricted` を強制する名前空間が求めるように、これらも取り除くには、値を一つ設定します。その場合、各ステップは Runner 自身のユーザーで動きます:

```yaml title="values.yaml"
platform:
  preset: restricted
```

OpenShift では `openshift` を、GKE Autopilot では `gke-autopilot` を設定します。すべてのコンテナーとそのユーザーは[各コンテナーにできること](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)に一覧があります。サービス自身の `podSecurityContext` や `containerSecurityContext` に設定したものは、チャートの値より優先されます。

チャートは意図的に CPU の上限を設定しません。上限に達したコンテナーは、ノードが空いていても 0.1 秒ごとの残りの時間は止められ、応答中のリクエストはすべて待たされます。自分のポリシーが上限を求める場合は、`<service>.resources.limits.cpu` を設定してください。

## トラフィックを境界の内側に保つ

- **自ら外部へ接続しない。** [エアギャップ環境へのインストール](/docs/installation/air-gapped#自分のレジストリからインストールする) の値を使うと、誰かが連携を設定するまで、OneUptime はネットワークの外へ接続しません。各接続は [ネットワークの外への接続](/docs/self-hosted/architecture#ネットワークの外への接続) に一覧があります。
- **ネットワークポリシー。** チャートは `NetworkPolicy` を作成しません。自分で書いてください: 受信トラフィックは ingress ゲートウェイへのものだけを許可し、サービス同士、データベース、DNS への到達を許可して、それ以外の送信はすべて拒否します。その後、メールサーバーなど、設定する各連携の送信を許可します。
- **プライベートアドレス。** モニター、Webhook、ワークフローがネットワーク内のどこに到達してよいかを決めます。[プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## 転送中のトラフィックを暗号化する

- インストールのアドレスの TLS は、独自の認証局の証明書を使って、ロードバランサーや ingress で終端します。インストールが Let's Encrypt に証明書を注文するのは、`ssl.provision` をオンにしたときだけです。
- `ssl.skipVerification` はオフのままにしてください。インストールが行うすべての呼び出しで証明書の確認がオフになります。代わりに、`ssl.trustedCaBundle` で社内の認証局を信頼してください。[独自の認証局を信頼する](/docs/self-hosted/private-network-access#独自の認証局を信頼する) を参照してください。
- 独自のドメインにある各ステータスページの証明書をアップロードします: ない場合、インストールは Let's Encrypt にそれを注文します。[ステータスページの証明書](/docs/status-pages/branding-and-domains#ssl-証明書) を参照してください。

## 大勢のアクセスに耐える

ステータスページへのアクセスが最も集中するのは、何かがダウンしていて、アプリが最も忙しいときです。ingress ゲートウェイがその負荷をアプリから引き受けます:

- **ステータスページのマイクロキャッシュ。** ゲートウェイは、誰でも開けるステータスページについてアプリが返した応答を、アプリが許す秒数だけ保持し、次の訪問者には自分で応答し、アプリが再起動中や障害中も提供し続けます。プライベートなページ、パスワードやシングルサインオンで保護されたページ、IP 許可リストのあるページのものは何も保持せず、`Authorization` ヘッダー付きで求められたものも保持しません。唯一の例外は、リンクを知っていれば誰でも見られる、ページに埋め込まれたステータスバッジです: オフにしたバッジや、トークンを再生成したバッジも、古いリンクで最大 3 分間表示されます。既定でオンです: `config.env` の `NGINX_STATUS_PAGE_PROXY_CACHE=false`、または Helm チャートの `nginx.statusPageProxyCache.enabled: false` でオフになります。
- **ページ自身のファイル。** ゲートウェイは、内容に応じて名前が変わる OneUptime のページのスクリプト、スタイルシート、フォントも保持します。アプリは誰にでもそれらを一年間保持することを許しているため、大勢の最初の訪問でも、アプリが再起動している間でも、それらはゲートウェイから読み込まれます。
- **訪問者のアドレスごとのレート制限。** `config.env` の `NGINX_EDGE_RATE_LIMIT=true`、または Helm チャートの `nginx.edgeRateLimit.enabled: true` は、公開ステータスページとダッシュボードの API で、各訪問者のアドレスを毎秒 60 リクエスト、一度に追加で 120 までに制限し、それを超えると `429` を返します。`NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` と `NGINX_EDGE_RATE_LIMIT_BURST`、または `requestsPerSecond` と `burst` で数値を変えられます。ゲートウェイが各訪問者自身のアドレスを見られる場合にだけオンにしてください: それを隠すプロキシやロードバランサーの背後では、すべての訪問者が一つの制限を共有します。[訪問者のアドレス](/docs/installation/docker-compose#訪問者のアドレス) と、Helm チャートの `nginx.service.externalTrafficPolicy` を参照してください。

## サインインする人を管理する

- **シングルサインオン。** どのエディションでも、ID プロバイダーに対して SAML または OpenID Connect で人をサインインさせます: [SSO](/docs/identity/sso) と、すべてのプロジェクトに一度に適用する [グローバル SSO](/docs/identity/global-sso) を参照してください。PIV や CAC の資格情報を受け付ける ID プロバイダーは、この方法でそれらを OneUptime に持ち込みます。
- **必須にする。** **Admin Dashboard > 設定 > シングルサインオン** で、サーバー全体の **サインインに SSO を必須にする** をオンにします: すべてのプロジェクトで、マスター管理者以外の全員に SSO が必須になり、サインインページには SSO だけが表示されます。
- **サインインリンク。** サインインページでは、パスワードなしでサインインできるリンクをメールで送ることができます。2 要素認証は引き続き適用されます。ページから外し、送信済みのリンクも止めるには、 **Admin Dashboard > 設定 > 認証** の **メールで送信したリンクでのサインインを許可** をオフにします。[メールで届いたリンクでサインインする](/docs/introduction/your-account#メールで届いたリンクでサインインする) を参照してください。
- **二要素。** パスワードでサインインする人は、二つ目の要素として認証アプリやセキュリティキーを追加できます。
- **マスター管理者の二要素。** **Admin Dashboard > 設定 > 認証** で **すべてのマスター管理者に2要素認証を必須にする** をオンにすると、パスワードやメールで送られたリンクでサインインするマスター管理者は全員、二つ目のステップも求められます。後からマスター管理者になった人も同じです。オンにすると、二つ目の要素を持たないマスター管理者はサインアウトされ (オンにしたセッションを除く)、各自が次回のサインイン時に認証アプリかセキュリティキーを設定します。オンの間、マスター管理者は自分の二要素認証をオフにできません。シングルサインオンでアカウントが作られたマスター管理者は除外されます: その ID プロバイダーが二つ目の要素を求めるためです。メールで送られたリンクでサインインするときだけは、二つ目のステップも求められます。
- **アカウント。** [SCIM](/docs/identity/scim) (Enterprise Edition) で ID プロバイダーからアカウントを作成、削除すると、組織を離れた人はアカウントの削除とともにアクセスを失います。
- **招待の候補。** 招待するアドレスを入力すると、OneUptime はそのプロジェクト自身のメンバーを候補に表示し、サーバー上のすべてのアカウントはマスター管理者にだけ表示します。サーバーが複数の組織をホストしている場合は、**Admin Dashboard > 設定 > 認証** の **このサーバーのすべてのアカウントを候補に表示** をオフのままにしてください: オンにすると、プロジェクトに人を招待できる誰にでも、サーバー上のすべてのアカウントの名前とメールアドレスが表示されます。
- **招待なしの参加。** チームに追加された人は、まず招待を承諾します。サーバーが複数の組織をホストしている場合は、**Admin Dashboard > 設定 > 認証** の **招待なしでメンバーをチームに追加する** をオフのままにしてください: オンにすると、チームに人を追加できる誰もが、サーバー上のどのアカウントでも、持ち主に尋ねることなく自分のプロジェクトに入れられます。[招待なしでメンバーを追加する](/docs/permissions/inviting-people#招待なしでメンバーを追加する) を参照してください。
- **セッション。** [セッションの長さ](/docs/self-hosted/session-length) (Enterprise Edition) で、サインインが続く時間と、使われないまま置いておける時間を制限します。
- **最小権限。** 各ユーザー、チーム、API キーには必要な権限だけを与え、各 API キーには有効期限を設定します。[権限](/docs/permissions/index) を参照してください。

### マスター管理者が再び入れるようにする

二つ目のステップやパスワードを失ったマスター管理者は、別のマスター管理者にリセットを依頼します。マスター管理者が一人しかいない場合は、OneUptime が動いている場所で次のコマンドを実行すると、再び入れるようになります:

:::tabs
@tab Docker Compose
OneUptime をインストールしたフォルダーで:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

このコマンドは、そのアカウントの認証アプリ、パスキー、セキュリティキー、バックアップコードを削除し、セッションを終了して、新しいパスワードを選ぶためのリンクを表示します。リンクは一日以内に一度だけ、それを持っている人なら誰でも使えます。以前から二つ目のステップが求められていた場合は、これからも求められ、次回のサインイン時に新しく設定します。コマンドが使えるのはマスター管理者に対してだけで、そのプロジェクトの [監査ログ](/docs/configuration/audit-logs) (Enterprise Edition) に記録されます。

スタンドアロン・クイックスタートでは、`docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com` を実行します。

## 起きたことを記録する

- すべてのプロジェクトで [監査ログ](/docs/configuration/audit-logs) (Enterprise Edition) をオンにします。各エントリは、誰が操作したか、どのリソースに何をしたか、そしてその変更を記録します。エントリは誰も編集や削除ができず、7 日から 180 日間保持されます。
- より長く保持するには、エントリを記録と同時に SIEM、syslog の受信側、ストレージに送ります: [監査ログのエクスポート](/docs/configuration/audit-log-export) を参照してください。
- Kubernetes の監査ログと、ロードバランサーやノードのログは、自分のプラットフォームから得られます。

## シークレットをシークレットストアに保管する

チャートが必要とするパスワードとキーは、`values.yaml` に書くのではなく、チャートの `existingSecret` の値と `externalSecrets` を通して、自分で作成した Kubernetes シークレットとして渡してください。[シークレット](/docs/self-hosted/secrets) には、それぞれについて、変更すると何が壊れるか、どうローテーションするかが載っています。`encryptionSecret` のローテーションは、そこで説明しているローテーションの Job でだけ行ってください: 新しい値だけを設定すると、保存されているすべての認証情報が読めなくなります。`ENCRYPTION_SECRET` のコピーはバックアップと一緒に保管してください: それなしで復元したバックアップでは、含まれるすべての認証情報が空として読み取られます。

### ファイルからシークレットを読み取る

これらの設定はそれぞれ、代わりにファイルから読み取ることもできます。`ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret` のように `NAME_FILE` にファイルのパスを設定すると、OneUptime は `NAME` をそのファイルから、前後の空白と改行を除いて読み取ります:

- `ENCRYPTION_SECRET`、`ENCRYPTION_SECRET_PREVIOUS`、`ONEUPTIME_SECRET`、`REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD` と Valkey のパスワード: `VALKEY_PASSWORD`、`VALKEY_SENTINEL_PASSWORD`
- サーバーのメールのシークレット: `GLOBAL_EMAIL_SMTP_PASSWORD`、`GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`、`GLOBAL_EMAIL_SENDGRID_API_KEY`、`GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`、`GLOBAL_EMAIL_MAILGUN_API_KEY`、`GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN`、`GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`、`VAPID_PRIVATE_KEY`、`LETS_ENCRYPT_ACCOUNT_KEY`
- これまでどおり `DATABASE_PASSWORD`

`NAME` と `NAME_FILE` の両方が設定されている場合は、ファイルが優先されます。起動時に、OneUptime のログはファイルから読み取った各設定の名前を示し、`NAME` に別の値が入っていた場合はそう伝えます。ファイルの内容をログに書くことは決してありません。読み取れないファイルや空のファイルがあると OneUptime は止まり、ログはその設定とファイルを示します。

### Docker Compose

`config.env` には Docker Compose のインストールのすべてのパスワードとキーが入るため、所有者だけが読めるようにしてください:

- `npm start` とインストーラーは、`config.env` を所有者だけが読み書きできるように作成します (モード `600`)。`config.example.env` から自分でコピーした `config.env` でも、`npm start` はシークレットを書き込む前に同じようにします。
- `npm start` と `npm run doctor` は、サーバーのほかのユーザーが読んだり変更したりできる古い `config.env` について警告します。`npm run doctor -- --fix` で、または次のコマンドで非公開にします:

```bash
chmod 600 config.env
```

- `npm start`、`npm run update`、`npm run doctor`、`npm run backup` は、`config.env` を所有するユーザーか root として実行してください。ほかのユーザーは非公開の `config.env` を読めません: `npm start`、`npm run update`、`npm run doctor` は止まり、誰のファイルか、何を実行すべきかを伝えます。インストールを別のユーザーに引き渡すには、`sudo chown <user> config.env` でファイルを渡します。
- `config.env` を読むコンテナーはありません: `npm start` がその設定を Docker Compose に渡します。`config.env` を非公開にしても、OneUptime 自体には何も変わりません。

シークレットを `config.env` から完全に外すには、Docker シークレットとしてアプリに渡します。`ENCRYPTION_SECRET` の場合:

:::steps
### キーをファイルに入れる

OneUptime が使っているキーを、アプリだけが読めるファイルに書き込みます。アプリは UID 1000 で動きます。同じキーを使い続けてください: 新しいキーでは、OneUptime が暗号化したものを読めません。

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### ファイルをアプリに渡す

`docker-compose.yml` の隣に `docker-compose.override.yml` を作成するか、既存のファイルに次を追加します:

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

ingress がキーを読み取るのは、アプリに証明書を問い合わせられないときだけです。

### OneUptime にファイルを指定する

`config.env` で `ENCRYPTION_SECRET` を空にし、ファイルを指定します:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime をもう一度起動する

```bash
npm start
```

アプリは、キーをどこから読み取ったかを示します:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

`ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.` と出力されます。
:::

キーのコピーはバックアップと一緒に保管してください: `npm run backup` はデータベースを保存し、復元したデータベースには同じ `ENCRYPTION_SECRET` が必要です。

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

`VAPID_PRIVATE_KEY`、`LETS_ENCRYPT_ACCOUNT_KEY`、`GLOBAL_TWILIO_AUTH_TOKEN`、`GLOBAL_EMAIL_` のシークレットも、ingress を除いて同じように移せます: これらを読むのはアプリだけです。`ONEUPTIME_SECRET`、`REGISTER_PROBE_KEY`、`CLICKHOUSE_PASSWORD`、`VALKEY_PASSWORD` は `config.env` に残してください: ingress、プローブ、そして Docker Compose が動かす ClickHouse と Valkey も、そこからそれらを読み取ります。

### Kubernetes

チャートは、各ポッドにシークレットを Kubernetes Secret から渡します。代わりにシークレットストアから読み取るには、[Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) と、ストアに対応するそのプロバイダー (HashiCorp Vault、AWS Secrets Manager、Azure Key Vault、Google Secret Manager) で、それらをファイルとしてマウントします。その後、各ファイルを `NAME_FILE` で指定します。

リリースの名前空間に、キーを `encryption-secret` という名前のファイルに入れる、`oneuptime-secrets` という名前の `SecretProviderClass` を作成します。その後、`values.yaml` に次を追加します:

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

最上位の `extraVolumes`、`extraVolumeMounts`、`extraEnv` は、これらのシークレットを読むすべてのサービスに届くため、どのサービスも同じキーを読み取ります。チャートは引き続きその Secret から `ENCRYPTION_SECRET` を設定しますが、ファイルが優先され、各ポッドのログは起動時にそのファイルを示します。

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

`ONEUPTIME_SECRET_FILE` を使うと、`helm test`、doctor CronJob、CloudNativePG のバックアップレポートも同じファイルからクラスターキーを読むため、チャートはそのファイルを含むボリュームをそれらのポッドにもマウントします。2 つの CronJob はそれぞれ専用のサービスアカウント `<release>-doctor` と `<release>-postgresql-cnpg-backup-report` で動きます。サービスアカウントを名前で許可するストアでは、これらも許可してください。

インストールが使っているキーをストアに入れてください。新しいキーでは、OneUptime が暗号化したものを読めません。チャートが作成したキーは次で表示できます:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

HashiCorp Vault では、その CSI プロバイダーを使ってください。Vault Agent Injector には各ポッドへのアノテーションが必要ですが、チャートではそれを追加できません。チャートが動かすデータベースのパスワードはチャートの Secret に残ります: データベースはそこからそれらを読み取ります。

## 保存データを保護する

OneUptime は、構成とジョブのキューを PostgreSQL に、テレメトリを ClickHouse に、キャッシュを Valkey に保持します。それらが使うボリュームは、ストレージプラットフォームで暗号化してください。バックアップを取り、復元をテストします: [バックアップ](/docs/installation/backups) にあるとおり、Enterprise Edition は PostgreSQL と ClickHouse を、自分で運用する S3 互換ストレージにバックアップします。

ClickHouse は独自の記録も保持します。実行するすべてのクエリを値を埋めた状態で `system.query_log` に書き込み、`debug` と `trace` のログレベルでは、計画した条件をサーバーログと `system.text_log` に書き込みます。セキュリティスキャンは、探す語句がどのログレベルでもこれらの記録に残らないように送ります。個人の値を比較する読み取りも同じように値を送り、クラスターでは、各シャードに送られて記録されるクエリにも値が残りません: 対象は、誰かが検索したアドレスと、スクラブルールがそれを隠すトークン、セキュリティケースのメール、アドレス、URL、ハッシュ、脅威インテリジェンスで照会した値、ウォッチリストのエントリ、ネットワークトラフィックを読み取るアドレス、値を含むメトリクス名、そして独自のものを含むデータ型のパターンです。ClickHouse を古いアナライザー (`enable_analyzer = 0`) に設定すると、24.8 を含む一部のバージョンの `trace` 行には、これらの読み取りの一つがインデックスで照会した値がまだ表示されることがあります。ログ検索のテキストやフィルターに入力したアドレスなど、そのほかの読み取りは値をそのまま送ります。OneUptime 自身の ClickHouse は `warning` でログを記録し、システムログを限られた期間だけ保持します。独自の ClickHouse を動かす場合も同じようにしてください: [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) のファイルと同じく、`<logger><level>warning</level></logger>` を設定し、`system.query_log` と `system.text_log` に TTL を設定します。

## パッチ

[サプライチェーンセキュリティ](/docs/self-hosted/supply-chain-security) のとおり、各リリースを動かす前に確認し、[アップグレード](/docs/installation/upgrading) でそのノートを読みます。OneUptime はセキュリティアドバイザリを GitHub で公開しています。インターネットにアクセスできないネットワークでは、[アップデートの確認](/docs/self-hosted/update-checks) がミラーからそれを読み、動かしているバージョンに影響するものがあればマスター管理者に知らせます。

ingress ゲートウェイは nginx を動かしており、OneUptime はそれを自身の `nginx` イメージに組み込んでいるため、nginx のセキュリティ修正は OneUptime のリリースで届きます。ゲートウェイがどの nginx を動かしているかを確認するには (Docker Compose では、OneUptime をインストールしたフォルダーで):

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

### アップグレードできるまで HTTP/2 をオフにする

ゲートウェイがインストール自身のアドレスの HTTPS ポートで HTTP/2 を使うのは、そのアドレスの TLS を自分で終端するときだけです。証明書は Let's Encrypt のもの (Docker Compose では `PROVISION_SSL=true`、Kubernetes では `ssl.provision: true`) でも、独自のもの (`SSL_CERTIFICATE_FILE`、`ssl.certificate.existingSecret`) でもかまいません。gRPC 経由の OTLP のポート 4317 では、TLS なしで HTTP/2 を使います。独自のロードバランサーや ingress が前段で TLS を終端する場合、ゲートウェイは HTTPS ポートでは HTTP/1.1 だけを使います。

そのため、nginx が HTTP/2 の脆弱性を修正したのに OneUptime をまだアップグレードできない場合は、TLS を終端するゲートウェイで HTTP/2 をオフにします。修正はアップグレードであり、この設定はアップグレードできるまで HTTP/2 を閉じるものです。たとえば nginx 1.30.7 は CVE-2026-123007 と CVE-2026-123633 を修正しました。これらは、ゲートウェイに到達できる誰もがそのワーカープロセスをクラッシュさせ、場合によってはその中でコードを実行できるものでした。古い nginx のゲートウェイには両方があり、この設定がまだないリリースのものです: アップグレードしてください。

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

その後、新しい `config.env` でコンテナーを作り直します:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

その後、それを適用します:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

その後、ゲートウェイのログに `HTTP/2 is off` と表示されます。HTTP/2 を求めるリクエストには HTTP/1.1 で応答します: これは、HTTP/2 がオフの間は `1.1` を、オンの間は `2` を出力します。

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **動かなくなるもの。** インストールのアドレスへの gRPC 経由の OTLP です。gRPC には HTTP/2 が必要なため、ゲートウェイはエクスポーターの接続を拒否し、エクスポーターはアプリケーションプロトコルに関する TLS エラーを報告します。HTTP 経由の OTLP は引き続き動作し、ブラウザーは HTTP/1.1 に切り替えます。
- **続く期間。** 元に戻すまでです: `NGINX_HTTP2=on`、または Kubernetes では `nginx.http2: true`。再起動やアップグレードでも保たれるため、ゲートウェイが修正済みの nginx を動かすようになったら元に戻してください。それまでは、Docker Compose では `npm start` と `npm run doctor` が、Kubernetes では `helm install` と `helm upgrade` が、オフになっていることを示します。
- **修正しないもの。** HTTP/2 以外のすべてです。nginx 1.30.7 は CVE-2026-118899 も修正しました。これは、独自のドメインにあるステータスページのものを含め、証明書を持つすべての HTTPS リスナーに及ぶ、TLS 1.3 経由のサービス拒否です。それを修正できるのはアップグレードだけです。

## 暗号と FIPS 140

OneUptime のイメージは、FIPS 140 検証済みのビルドではありません。サービスは、OpenSSL や AWS-LC など、使用する暗号ライブラリを組み込んでビルドされていますが、そのいずれも FIPS 140 検証済みのモジュールではありません。PostgreSQL、ClickHouse、Valkey は、それぞれ独自の暗号ライブラリを使います。ノードを FIPS モードで動かしても、コンテナーの中で動くものは変わりません。

FIPS 140 検証済みの暗号が必要な場合:

- クラスターの外からの TLS は、検証済みモジュールを使うロードバランサーや ingress コントローラーで終端し、クラスターの内部ネットワークは境界の内側に保ちます。
- データベースのボリュームは、ストレージプラットフォームの検証済みモジュールで暗号化します。
- 要件については [OneUptime](mailto:sales@oneuptime.com) にご相談ください。

### 耐量子暗号（TLS 1.3 ハイブリッド鍵交換）

OneUptime の nginx イングレスが TLS を終端する場合（独自ドメインのステータスページ、または `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE` を使用したインストール先アドレス）、デフォルトで `TLSv1.2 TLSv1.3` を使用し、従来の ECDHE フォールバックよりも耐量子ハイブリッド ML-KEM 鍵交換グループを優先します。

- **デフォルトのハイブリッドグループ:** `X25519MLKEM768`、`SecP256r1MLKEM768`、および `SecP384r1MLKEM1024`（NIST FIPS 203 ML-KEM と従来の X25519 / NIST P-256 / P-384 の組み合わせ）。ハイブリッドグループを通知しないクライアントには `X25519`、`prime256v1`、`secp384r1`、`secp521r1` へ自動的にフォールバックします。
- **TLS 1.3 専用またはカスタムグループ:** TLS 1.2 を無効にするには `NGINX_SSL_PROTOCOLS="TLSv1.3"`（Helm では `nginx.sslProtocols: "TLSv1.3"`）を設定し、OpenSSL グループ一覧をカスタマイズするには `NGINX_SSL_ECDH_CURVE`（Helm では `nginx.sslEcdhCurve`）を上書きします。非推奨プロトコル（`TLSv1`、`TLSv1.1`、`SSLv3`）は決して受け入れられません。 The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **可観測性と検証:** イングレスのアクセスログの各 HTTPS 行に `tls_proto`、`tls_cipher`、および `tls_group`（`$ssl_curve`）が記録されるため、ハイブリッド ML-KEM と従来の ECDHE の交渉割合を監査できます。OpenSSL 3.5 以降で稼働中のエンドポイントを検証することもできます。

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

これにより、TLS 1.3 の鍵合意が「今収集して後で復号する（harvest-now, decrypt-later）」攻撃から保護されます。X.509 サーバー証明書は公開 CA およびブラウザでの耐量子署名標準化を待つ間は従来方式（ECDSA/RSA）のままとなり、上記の FIPS 140 に関する注記も引き続き適用されます。

## チェックリスト

| 要件 | 満たす場所 |
| --- | --- |
| コンテナーが root なし、権限昇格なし、ケーパビリティを削除して動く | Helm チャートの既定値。データベース、プローブ、グローバル Runner には `platform.preset: restricted` |
| 不要な送信接続がない | エアギャップ環境向けの値と、自分のネットワークポリシー |
| 暗号化された通信 | ロードバランサーや ingress での TLS |
| 一元化されたサインイン、多要素認証 | **サインインに SSO を必須にする** を使った SSO、ID プロバイダーの認証要素 |
| アカウントのライフサイクル | ID プロバイダーからの SCIM |
| セッションの制限 | セッションの長さ |
| 改ざんできない監査証跡の一元的な保管 | 監査ログと監査ログのエクスポート |
| 出所の分かるソフトウェア | イメージとチャートの署名、SBOM、脆弱性レポート |
| 読み取れるファイルにシークレットを置かない | 所有者だけが読める `config.env`、Docker シークレットや CSI シークレットボリュームを使う `NAME_FILE` 設定 |
| FIPS 140 検証済みの暗号 | 上記のとおり、ロードバランサー、ingress、ストレージ |

## 次のステップ

:::cards
- [NIST SP 800-53 の管理策マッピング](/docs/self-hosted/nist-800-53): 各管理策ファミリーについて、OneUptime が対応するものと、自分の責任として残るもの。
- [サプライチェーンセキュリティ](/docs/self-hosted/supply-chain-security): すべてのイメージとチャートを動かす前に確認します。
- [エアギャップ環境へのインストール](/docs/installation/air-gapped): インターネットのないネットワークにリリースを持ち込みます。
:::
