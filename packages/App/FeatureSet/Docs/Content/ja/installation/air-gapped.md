# エアギャップ環境へのインストール

インターネットへの経路がない Kubernetes クラスターに、または [Docker Compose](#docker-compose) で専用のサーバーに、OneUptime をインストールします。リリースのイメージと署名付きの Helm チャートを持ち込み、チャートを自分のレジストリに向け、Enterprise Edition のライセンスをオフラインで有効化します。イメージとチャートはほかのどのインストールとも同じです: エアギャップ専用のエディションはありません。

:::cards
- [リリースを持ち込む](#リリースを持ち込む): 一つのスクリプトがすべてのイメージとチャートを保存し、自分のレジストリに読み込みます。
- [自分のレジストリからインストールする](#自分のレジストリからインストールする): チャートをエアギャップの内側に向ける値。
- [Enterprise Edition のライセンスをオフラインで有効化する](#enterprise-edition-のライセンスをオフラインで有効化する): インストールの中で検証される、署名付きのトークン。
- [それでも外部に接続するもの](#それでも外部に接続するもの): 残るすべての接続と、代わりに使うもの。
- [Docker Compose](#docker-compose): バンドルから、または自分のレジストリから、1 台のサーバーをインストール、アップデートします。
:::

## 始める前に

- **インターネットに接続されたマシン**: [Helm 3](https://helm.sh/docs/intro/install/) と、イメージをコピーするための `crane`、`skopeo`、`docker` のいずれかがあるもの。
- **エアギャップ内のレジストリ**: クラスターがイメージを取得するレジストリと、認証情報を求める場合はそのための Kubernetes のプルシークレット。
- **エアギャップ内のマシン**: そのレジストリに到達でき、同じイメージツールと、クラスター用の `helm` と `kubectl` があるもの。

## リリースを持ち込む

:::steps
### スクリプトをダウンロードする

インターネットに接続されたマシンで、OneUptime Cloud を含め、どの OneUptime も配信しているスクリプトをダウンロードします:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### リリースが動かすものを確認する

```bash
bash air-gap.sh images --version 14.0.102
```

リリースのチャートをダウンロードし、それが動かすすべてのイメージを表示します: OneUptime 自身のものと、チャートがデプロイする PostgreSQL、ClickHouse、Valkey のイメージです。PgBouncer、vLLM、データベースのオペレーターなど、値でオンにするもののイメージも一覧に含めるには `--values values.yaml` を、Enterprise Edition には `--edition enterprise` を追加します。

### 署名を確認する

Sigstore にまだ到達できるうちに、各イメージとチャートが OneUptime の公開したものであることを確認します: [サプライチェーンセキュリティ](/docs/self-hosted/supply-chain-security) を参照してください。

### バンドルを保存する

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

フォルダー `oneuptime-air-gap-14.0.102` を書き出します: ファイルにしたすべてのイメージ、署名付きのチャート、インストールが動き出してからそれを確認する `diagnose.sh`、そしてすべてのファイルのチェックサムである `SHA256SUMS` です。保存するのは `linux/amd64` のイメージです。Arm のクラスターには `--platform linux/arm64` を追加します。

### フォルダーを持ち込む

ネットワークが許す方法で、フォルダー全体をエアギャップの内側にコピーします。その中のものは、向こう側でインターネットを必要としません。

### 自分のレジストリにプッシュする

エアギャップ内のマシンで:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

まずすべてのファイルを `SHA256SUMS` と照合し、一つでも異なれば何もプッシュせずに止まります。次に、すべてのイメージを同じ名前とタグで自分のレジストリの下にプッシュし、チャートをそこに向ける値を表示します。`crane` や `skopeo` に、信頼していない証明書を持つレジストリへ接続させる場合は、`--insecure` を追加します。
:::

## 自分のレジストリからインストールする

次の値は、一つの設定 `global.imageRegistry` ですべてのイメージを自分のレジストリに移し、OneUptime が自ら行う各接続をオフにします:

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

| 設定 | 何をするか |
| --- | --- |
| `global.imageRegistry` | OneUptime のイメージ (チャートの kubectl の Job も動かす Runner のイメージを含む) と、PostgreSQL、ClickHouse、Valkey、PgBouncer、vLLM のイメージを、`air-gap.sh push` が使った名前で自分のレジストリから取得します。 |
| `image.tag` | 持ち込んだリリースに固定します。 |
| `imagePullSecrets` | チャートが動かすすべての Pod に、自分のレジストリ用のプルシークレットを渡します。 |
| `updateCheck.disabled` | GitHub の API に対する、新しいリリースとセキュリティアドバイザリの毎日の確認を止めます。[アップデートとセキュリティの確認](/docs/self-hosted/update-checks) を参照してください。 |
| `instanceCheckIn.disabled` | `oneuptime.com` への毎日のチェックインを止め、サインアップフォームにそこからのリリースメールの案内を表示しなくなります。 |
| `dnsConfig.nameservers` | プローブがフォールバックする公開リゾルバーを外し、すべての名前解決を自分の DNS にとどめます。 |
| `probes.one.internetAccessCheckEnabled` | プローブが、まだインターネットに接続できるかを `google.com` などのよく知られたサイトに問い合わせるのを止めます。失敗したチェックはすべてそのまま報告されます。エアギャップ内の[カスタムプローブ](/docs/probe/custom-probe)では、`PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` を設定してください。 |
| `probes.one.allowPrivateNetworkMonitors`、`webhooks.allowPrivateNetwork` | モニターと Webhook がプライベートアドレスに到達できるようにします。エアギャップ内のアドレスはすべてプライベートアドレスです。[プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。 |

Enterprise Edition の場合は、`image` の下に `type: enterprise-edition` を追加します。その後、バンドル内のチャートからインストールします:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` は、CloudNativePG の `ghcr.io/cloudnative-pg/postgresql` のように、名前にすでにレジストリを含むイメージをそのままにします。`air-gap.sh push` はそれらのイメージを一覧表示します: `postgresOperator.cnpg.imageName` など、各イメージを指定する値を、自分のレジストリにあるそのコピーに設定してください。チャートがインストールできるオペレーター (KEDA、CloudNativePG、Altinity の ClickHouse オペレーター) は、それぞれ自身の値からレジストリを取得します。

## Enterprise Edition のライセンスをオフラインで有効化する

外部への経路がない Enterprise Edition のインストールは、ライセンスキーの代わりに、署名付きのライセンストークンで有効化します。マスター管理者が **Admin Dashboard > 設定 > ライセンス** で **インスタンス ID** を確認し、OneUptime がそのインスタンス用のトークンを発行します。インストールは、リリースに組み込まれた署名鍵でトークンを検証し、OneUptime に接続することはありません。[オフラインでの有効化](/docs/self-hosted/enterprise#オフラインでの有効化-ネットワークから隔離されたインストール) を参照してください。

## アップグレード

アップグレードも同じ経路をたどります。次のリリースのバンドルを `air-gap.sh save --version` で保存して持ち込み、プッシュして `image.tag` を変更します。新しいチャートで `helm upgrade` を実行する前に、[アップグレード](/docs/installation/upgrading) でそのリリースのノートを読んでください。チャートは、データベースのマイグレーションをクラスター内の専用の Job で実行します。

## Docker Compose

[Docker Compose](/docs/installation/docker-compose) で OneUptime を動かすサーバーは、各リリースを専用のバンドルで持ち込みます: compose ファイルが動かすすべてのイメージ (データベースとバックアップのものを含む) と、`npm start` と `npm run update` が実行するリリースのファイルです。同じスクリプトが、インターネットに接続されたマシンでバンドルを保存し、サーバーでそれを読み込みます。インターネットに接続されたマシンには、Helm ではなく git とイメージツールが必要です。サーバーに必要なのは、どの Docker Compose のインストールにも必要なものです: Docker Compose を含む Docker、git、Node.js。

:::steps
### リリースを保存する

インターネットに接続されたマシンで:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

フォルダー `oneuptime-air-gap-14.0.102` を書き出します: ファイルにしたすべてのイメージ、そのリリースだけを含む git リポジトリとしてのリリースのファイル、そして `SHA256SUMS` です。Enterprise Edition には `--edition enterprise` を、Arm のサーバーには `--platform linux/arm64` を追加します。`--source` を付けると、リリースのファイルを GitHub ではなく、自分の OneUptime リポジトリのコピーから取得します。

### サーバーに持ち込む

ネットワークが許す方法で、フォルダー全体をサーバーにコピーします。

### インストールする

サーバーで:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

まずすべてのファイルを `SHA256SUMS` と照合し、一つでも異なれば何も変更せずに止まります。次に、すべてのイメージを compose ファイルが使う名前で Docker に読み込み、リリースのファイルを新しいフォルダー `oneuptime` にチェックアウトして、`APP_TAG` をそのリリースに設定した `config.env` を書き出します。そこで `HOST` と下記の設定を行ってから、OneUptime を起動します: `cd oneuptime && npm start`。
:::

`config.env` の次の設定は、上記のチャートの値と同じように、OneUptime が自ら行う各接続をオフにします:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

残る接続は、[それでも外部に接続するもの](#それでも外部に接続するもの) にあるものです。その設定も `config.env` にあります: MCP のサインインには `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true`、証明書の失効チェックには `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false`、ClamAV には `CLAMAV_PRIVATE_MIRROR`、`CLAMAV_DISABLE_FRESHCLAM=true`、または `CLAMAV_HOST` です。

### バンドルからアップデートする

次のリリースも同じ方法で保存し、そのフォルダーを持ち込んで、インストールのフォルダーで次を実行します:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

`npm run update` は、何かを変更する前に、バンドルのすべてのファイルを `SHA256SUMS` と照合し、このインストールが動かすエディションをこのサーバーのプロセッサー向けにバンドルが含んでいることを確認します。その後、どのアップデートでも行う確認 (メジャーバージョンのガード、バックアップ、ディスクの空き容量) を経て、GitHub ではなくバンドルからリリースのファイルを取得します。ファイルを入れ替える前にイメージを Docker に読み込み、`docker compose pull` を省き、`APP_TAG` をそのリリースに設定して起動します。先に [アップグレード](/docs/installation/upgrading) でそのリリースのノートを読み、メジャーバージョンは一つずつ、それぞれのバンドルで上げてください。`npm run rollback` も同じように、戻る先のリリースのバンドルから戻します: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`。

`npm run update` は、GitHub に到達できずバンドルもない場合、そう伝えてバンドルからアップデートする方法を示し、何も変更しません。

### 自分のレジストリを使う

代わりにエアギャップ内のレジストリからプルするには、チャートの場合と同じように、バンドルをそこにプッシュします:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

次に、`push` が表示するとおりに、`config.env` の `IMAGE_REGISTRY` にそのレジストリを設定します:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

すると Docker Compose は、データベースのものも含めすべてのイメージを、`registry.example.com/oneuptime/app:14.0.102` や `registry.example.com/postgres:15` のように Docker Hub での名前で、そこからプルします。`backup.sh`、`restore.sh`、オフサイトのバックアップコピーも、そこからイメージを取得します。`registry.example.com:5000/oneuptime` のようにパスを含むレジストリも、同じように使えます。空の場合、イメージは Docker Hub から取得されます。

リリースのファイルは、引き続きバンドルで持ち込みます: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` はファイルをバンドルから取得し、そのイメージも自分のレジストリの名前で読み込むため、何もプルしません。エアギャップ内にある OneUptime リポジトリのミラーをインストールの `origin` にしている場合、リリースをレジストリにプッシュしておけば、`npm run update` はファイルをミラーから取得し、イメージを自分のレジストリからプルします。

## それでも外部に接続するもの

上記の値を使うと、OneUptime が自らネットワークの外へ接続することはありません。残るものは、誰かが設定するか使うときにだけ外部に接続します:

| 接続 | いつ | エアギャップ内では |
| --- | --- | --- |
| モバイルアプリのプッシュ | 誰かがこのサーバーで OneUptime のモバイルアプリにサインインしたとき: プッシュは `oneuptime.com` にある OneUptime のプッシュリレーか、自分のトークンを使った Expo を経由します。 | 代わりに、メール、Webhook、ネットワーク内のチャットサーバーで人を呼び出します。[プッシュ通知](/docs/self-hosted/push-notifications) を参照してください。Android スマートフォンのアプリは、自分で運用するプッシュサーバーを通じて呼び出しを受け取れます。[Google のないスマートフォンを呼び出す](/docs/self-hosted/push-notifications#unifiedpush-によるエアギャップ環境のプッシュ) を参照してください。エアギャップ環境で APNs/FCM を使わずにモバイルでアラートを受け取るには、Enterprise Edition の [カスタム通知チャネル](/docs/self-hosted/custom-notification-channels#mqtt-ブローカーのトランスポート) を使って、社内の MQTT ブローカーに直接パブリッシュすることもできます。MDM で管理する Android でアラートを受け取る場合は、監査可能で GMS を一切使わない、Kotlin だけで書かれた [Android MQTT On-Call Companion テンプレート](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) と組み合わせてください。 |
| DNS モニターの DNSSEC チェック | 独自の DNS サーバーを指定していない DNS モニターは、`8.8.8.8` に対して DNSSEC をチェックします。 | 各 DNS モニターに自分の DNS サーバーを指定します。 |
| ドメインモニター | IANA を通じて見つけたレジストリの RDAP サーバーから、登録データを読み取ります。 | ドメインモニターは使いません。 |
| 証明書の失効チェック | `https` アドレスのモニターでは、プローブが、証明書に記されたアドレスで、その証明書を失効させたかどうかを発行者に問い合わせます。 | エアギャップ内で応答する独自の認証局の証明書なら、オンのままにします。公開の認証局の証明書なら、`probes.one.certificateRevocationCheckEnabled: false` を設定します: そうしないと、プローブは到達できない発行者ごとに数秒待ちます。 |
| MCP のサインイン | アドレスでメタデータを示す MCP クライアントについて、そのアドレスからメタデータを読み取ります。 | `mcpOAuth.disableClientIdMetadataDocuments: true` を設定します。 |
| 証明書 | `ssl.provision` をオンにすると、インストールは自身のアドレス用の証明書を Let's Encrypt に注文します。証明書をアップロードしていない、ステータスページ独自のドメイン用にも注文します。 | 自身のアドレスは `ssl.certificate.existingSecret` から自分の証明書で提供し ([独自の証明書を使う](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate) を参照)、各ステータスページのドメイン用の証明書をアップロードします。 TLS 検証を無効にすることなく、OneUptime、ClickHouse の S3/Ceph/MinIO バックアップとコールドティアリング、および SIP Voice Gateway 全体で内部 PKI CA を信頼するには、Helm で `ssl.trustedCaBundle` または Docker Compose で `TRUSTED_CA_CERTIFICATES_FILE` を設定します。 |
| マルウェアスキャン | `clamav.enabled` のとき、チャートの ClamAV は起動時に `database.clamav.net` からシグネチャをダウンロードし、最新の状態に保ちます。 | `clamav.privateMirror` に社内の CVD シグネチャミラーを指定する (社内 CA の HTTPS ミラーなら `ssl.trustedCaBundle` も設定します)、`clamav.existingSignaturesPvc` にシグネチャをあらかじめ入れて `clamav.disableFreshclam: true` を設定する、または自分で ClamAV デーモンを動かして `clamav.host` にそのアドレスを設定します。Docker Compose では、`CLAMAV_PRIVATE_MIRROR` または `CLAMAV_DISABLE_FRESHCLAM=true` を設定します。 |
| 連携 | メール、SMS と電話、Slack と Microsoft Teams、ホスト型の AI モデル: どれも設定したときだけです。 | 自分のメールサーバー、[SMS・通話ゲートウェイ](/docs/self-hosted/sms-and-call-gateway)、[自分で動かすモデル](/docs/ai/llm-provider) を使います。 |

[ネットワークの外への接続](/docs/self-hosted/architecture#ネットワークの外への接続) には、セルフホストのインストールが行うすべての接続が、それぞれのページとともに一覧されています。

## トラブルシューティング

:::details push が「does not match SHA256SUMS」で止まる
ファイルが持ち込む途中で変わりました。フォルダーをもう一度コピーしてください。`push` は、すべてのファイルが一致するまで何もプッシュしません。`load` と `npm run update` も同じように、イメージを読み込んだりファイルを変更したりする前に止まります。
:::

:::details Pod が ImagePullBackOff のままになる
`imagePullSecrets` がリリースの名前空間に存在する Secret を指定していること、そして `kubectl describe pod` が自分のレジストリの下のイメージを示していることを確認します。まだ別のレジストリを示しているイメージは、`global.imageRegistry` が書かれたとおりに残すものです: [自分のレジストリからインストールする](#自分のレジストリからインストールする) の注記を参照してください。
:::

:::details それ以外のものが動かない
`kubectl` がクラスターに到達できるコンピューターで、バンドルの `diagnose.sh` を実行します: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`。Pod、データベース、利用者が開くアドレスを確認し、何を直すべきかを示します。[インストールを確認する](/docs/installation/kubernetes#インストールを確認する) を参照してください。
:::

## 次のステップ

:::cards
- [サプライチェーンセキュリティ](/docs/self-hosted/supply-chain-security): すべてのイメージとチャートを、持ち込む前に確認します。
- [ハードニングガイド](/docs/self-hosted/hardening): 規制のあるネットワーク向けにインストールを堅牢化します。
- [NIST SP 800-53 の管理策マッピング](/docs/self-hosted/nist-800-53): OneUptime が対応するものと、自分の責任として残るもの。
- [エンタープライズ版](/docs/self-hosted/enterprise): エディション、ライセンス、オフラインでの有効化。
:::
