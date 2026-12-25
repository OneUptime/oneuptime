# CrowdSec

[CrowdSec](https://www.crowdsec.net/) が発生させたアラートを、その都度 OneUptime のセキュリティイベントで受信し、プロジェクトのブロックリストにあるアドレスを CrowdSec でブロックし、CrowdSec が BAN しているアドレスとイベントを照合します。CrowdSec 自身の通知プラグインが各アラートを CrowdSec 接続に送信し、接続は CrowdSec の検出からケースを開きます。ブロックをオンにすると、OneUptime はブロックした各アドレスとネットワークを CrowdSec の Local API を通じて BAN し、バウンサーが CAPTCHA を表示できる場所では CAPTCHA でチャレンジし、Local API を読み取るすべてのバウンサーがそれを適用します。CrowdSec が独自の判断でプロジェクト自身のアドレスのいずれかを BAN したときは、OneUptime がすぐにそれを知らせます。脅威インテリジェンスのフィードはバウンサーと同じように CrowdSec の決定を読むので、CrowdSec が別の場所で BAN したアドレスからのサインインや VPN セッションも一致します。

:::cards
- [接続を設定する](#接続を設定する): 接続と、CrowdSec のアラートをそこへ送信する通知。
- [受信される内容](#受信される内容): 各 CrowdSec アラートがどのようにセキュリティイベントになるか。
- [CrowdSec でアドレスをブロック](#crowdsec-でアドレスをブロック): ブロックリストにあるアドレスとネットワークを CrowdSec で BAN するか、CAPTCHA でチャレンジします。
- [独自の CA と、証明書を使うマシン](#独自の-ca-の背後にある-local-api): 独自の CA が署名した Local API に接続し、TLS 証明書でサインインします。
- [CrowdSec がプロジェクト自身のアドレスを BAN したとき](#crowdsec-がプロジェクト自身のアドレスを-ban-したとき): 開かれるケースと、その対処。
- [CrowdSec の決定を読み込む](#crowdsec-の決定を読み込む): CrowdSec が BAN しているアドレスを、コミュニティブロックリストも含めて、脅威インテリジェンスのフィードとして。
- [CrowdSec のブロックリストを読み込む](#crowdsec-のブロックリストを読み込む): CrowdSec Console が提供するリストを、脅威インテリジェンスのフィードとして。
- [トラブルシューティング](#トラブルシューティング): 各エラーの意味と変更すべき点。
:::

## 仕組み

```mermaid title="CrowdSec アラートからセキュリティイベントへ"
flowchart TB
    crowdsec["CrowdSec が<br/>アラートを発生"] --> profile["プロファイルが<br/>それを oneuptime<br/>通知に送信"]
    profile --> post["http プラグインが<br/>それを接続に<br/>送信"]
    post --> event["Detection Finding<br/>として保存"]
```

CrowdSec の Local API は、プロファイルが通知に送る各アラートを、その通知のプラグインに渡します。接続の通知は CrowdSec の `http` プラグインを使います。このプラグインはアラートを CrowdSec 独自の JSON のまま、取り込みキーを付け、接続を指定して、セキュリティイベントの取り込み口に POST します。OneUptime はそれを [OCSF](https://schema.ocsf.io/) の Detection Finding イベント（クラス `2004`）として保存し、検出ルールと照合し、接続の **ケースを開く重大度** 以上の CrowdSec 自身の検出ごとにケースを開きます。ポーリングは行いません。アラートは CrowdSec が発生させてから数秒で届きます。

## 前提条件

- OneUptime でプロジェクト所有者、プロジェクト管理者、またはセキュリティ管理者のロール。セキュリティメンバーとセキュリティ閲覧者は接続を見ることはできますが、変更はできません。
- CrowdSec 1.5 以降と、その Local API、および同梱の `http` 通知プラグイン。このページは CrowdSec v1.8.2 に基づいて書かれています。
- CrowdSec の Local API を実行するホストから OneUptime への送信 HTTPS。
- アドレスもブロックする場合: OneUptime から到達できる Local API と、パスワードまたは TLS クライアント証明書を使う OneUptime 用のマシン ([CrowdSec でアドレスをブロック](#crowdsec-でアドレスをブロック) を参照)。
- CrowdSec の決定を読み込む場合: OneUptime から到達できる Local API と、OneUptime 用のバウンサー ([CrowdSec の決定を読み込む](#crowdsec-の決定を読み込む) を参照)。

## 接続を設定する

:::steps
### OneUptime で接続を追加する

**製品 → セキュリティイベント → 接続** (`/dashboard/{projectId}/security-events/connections`) を開き、**接続を追加** をクリックし、**CrowdSec** を選んで **次へ** をクリックします。アラートを受信するだけなら、下の表の設定はすべて空のままにします。アドレスもブロックするなら、それらを入力します。

### 保存する前にテストする

**保存前にテスト** の下の **これらの設定をテスト** をクリックします。Local API が設定されていなければ、テストはそのことを伝え、どこにも接続しません。設定されていれば、Local API に到達してマシンとしてサインインし、何も保存しません。その後 **次へ** をクリックし、**アラート** ステップで接続に **名前** を付け、**ケースを開く重大度** を選んで作成します。

### CrowdSec ホストに通知を保存する

接続を作成すると、その **アラートを送信** が開きます。これは接続の行から再び開けます。**取り込みキーを選択** してから、キーと接続が入力済みの状態で表示される通知を、CrowdSec の Local API を実行するホストに保存します。

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### プロファイルのアラートをこの通知に送信する

`/etc/crowdsec/profiles.yaml` で、OneUptime に受信させたいアラートを持つ各プロファイルの `notifications` に `oneuptime` を追加し、CrowdSec をリロードします。

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### テストアラートを送信する

```bash
sudo cscli notifications test oneuptime
```

**アラートを送信** にはアラートが届いた時刻が表示され、**アラートを表示** でセキュリティイベント内のそのアラートを開けます。これは重大度 Informational のイベントで、ケースは開きません。
:::

| 設定 | 入力する内容 |
| --- | --- |
| **Local API の URL** | アドレスをブロックする場合のみ。OneUptime が CrowdSec の Local API に到達する場所で、例えば `https://crowdsec.example.com:8080` です。ネットワークをまたぐ場合は必ず `https` を使います。 |
| **マシン ID** | アドレスをブロックする場合のみ。OneUptime がパスワードでサインインするマシンで、CrowdSec ホストで `sudo cscli machines add oneuptime --auto -f -` により追加します。証明書でサインインするマシンには不要です。 |
| **CrowdSec でアドレスをブロック** | 新しい接続ではオフです。オンにすると、ブロックリストにあるアドレス、範囲、ネットワークを CrowdSec で BAN し、Local API の URL とマシンが必要です ([CrowdSec でアドレスをブロック](#crowdsec-でアドレスをブロック) を参照)。 |
| **CAPTCHA でチャレンジ** | 新しい接続ではオフです。オンにすると、チャレンジは CrowdSec での CAPTCHA の決定になります。バウンサーが CAPTCHA を表示できる場合にだけオンにしてください。ファイアウォールのバウンサーは表示できず、アドレスを通過させます ([CAPTCHA でチャレンジ](#captcha-でチャレンジ) を参照)。 |
| **マシンのパスワード** | アドレスをブロックする場合のみ。`cscli` がマシンについて出力したパスワード。証明書でサインインするマシンの場合は空のままにします。暗号化され、API から返されることはなく、二度と表示されません。接続の **認証情報を更新** で置き換えます。 |
| **CA 証明書** | **その他の項目** の中にある任意の項目。Local API の証明書に独自の CA が署名している場合の、その CA の証明書 (PEM)。OneUptime はこれで Local API の証明書を検証します ([独自の CA の背後にある Local API](#独自の-ca-の背後にある-local-api) を参照)。 |
| **クライアント証明書** | **その他の項目** の中にある任意の項目。パスワードの代わりに TLS 証明書でサインインするマシンの、PEM 形式の証明書。 |
| **クライアント鍵** | **その他の項目** の中で、クライアント証明書と一緒に指定します。その秘密鍵 (PEM、パスフレーズなし)。パスワードと同じように暗号化されます。 |

**アラート** ステップには、任意の **説明** と、オンで始まる **有効** もあります。有効になっていない接続は、受信したアラートをイベントとして保持し、それらからケースを開きません。

コンテナでは、通知は `/etc/crowdsec/notifications/` にマウントされたフォルダーに置き、コンテナを再起動すると読み込まれます。Kubernetes へのインストールでは、Helm の値の `config.notifications` で指定し、`profiles.yaml` はその隣の `config` に置きます。

## 受信される内容

CrowdSec が送信する各アラートは、ベンダーと製品が `CrowdSec` の 1 つの Detection Finding イベント（OCSF クラス `2004`）になります。

| CrowdSec のフィールド | OneUptime の列 |
| --- | --- |
| `uuid`、またはそれがないアラートではそのハッシュ | イベント UID。重複の除外にも使われます |
| `stop_at`、または `start_at` | イベント時刻 |
| `scenario` | ルール ID とルール名。ルール名は CrowdSec Hub でのシナリオのタイトル、またはその名前 |
| `source.ip`、または `Ip` アラートの `source.value` | 主体の IP |
| アラートまたはそのイベントの `target_fqdn` か `target_host`、なければそのイベントが示す `machine` | ターゲットホスト |
| `target_user`, `target_uri` | ターゲットのユーザーとリソース |
| 最初の決定の `type` | ステータス。BAN なら `Blocked`、CAPTCHA なら `Challenge`、決定がないかシミュレーションモードなら `Logged` |
| シナリオの振る舞い | 重大度と、その MITRE ATT&CK の戦術と手法 |
| `source.cn`、`source.as_name`、`events_count` など、その他すべて | `attributes`。ドット区切りのキーに展開したアラートのフィールド、最初の 10 件のイベントそのもの、そして `crowdsec.` の下に OneUptime による解釈 |

CrowdSec のアラートには独自の重大度がないため、OneUptime は CrowdSec Hub のラベル（`ssh:bruteforce`、`http:exploit`）に従い、シナリオが検出する内容から重大度を決めます。

| 振る舞い | 重大度 |
| --- | --- |
| CVE や AppSec コンポーネントがブロックしたものなどのエクスプロイト、または侵入後に攻撃者が行うこと | High |
| ブルートフォース、サービス拒否、不正行為、あり得ないサインイン、または OneUptime が分類できない振る舞い | Medium |
| スキャン、プローブ、クロール、ボット、スパム、クラウド監査で検出された変更 | Low |
| CrowdSec 自身のテストシナリオ | Informational |

**ケースを開く重大度** が **高以上** の場合、CrowdSec のエクスプロイトはケースを開き、スキャナーやパスワード推測者に対する日常的な BAN は検出ルールのためのイベントのままになります。ケースを開くのは CrowdSec 自身の検出だけです。誰かが `cscli` または CrowdSec Console で追加した決定、CrowdSec のブロックリストにあるアドレス、テストアラート、そして戻ってきた OneUptime 自身の BAN は重大度 Informational で、ケースを開きません。`cscli notifications reinject` のように 2 回送信されたアラートは、1 回だけ保存されます。

## CrowdSec でアドレスをブロック

接続で **CrowdSec でアドレスをブロック** をオンにすると、プロジェクトの [ブロックリスト](/docs/telemetry/security-cases#ブロックリスト) にあるアドレス、範囲、ネットワークが CrowdSec で BAN されます。その Local API を読み取るすべてのバウンサー (ファイアウォール、nginx、Traefik のバウンサーなど) は、CrowdSec 自身の BAN と同じように、それぞれが動作する場所でアドレスや範囲をブロックします。ブロックは、ブロックリストが適用される他のすべての場所と同じ承認、同じ自動対応の上限、同じ **解除** を経ます。

新しい接続ではこのスイッチはオフです。オンにするには次のようにします。

1. CrowdSec ホストで OneUptime 用のマシンを追加します。そのパスワードが出力されます。

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. OneUptime が Local API に到達できるようにします。Local API は、特に指定しない限り `127.0.0.1:8080` で待ち受けます。CrowdSec の `config.yaml` で `api.server.listen_uri` を設定し、Local API を TLS で、または `https` プロキシの背後で提供し、ファイアウォールで OneUptime のアドレスを通します。
3. 接続を編集し、**Local API の URL** と **マシン ID** を入力し、パスワードを **マシンのパスワード** に入れ、**CrowdSec でアドレスをブロック** をオンにして保存します。TLS 証明書でサインインするマシンは、代わりに **クライアント証明書** と **クライアント鍵** を指定します ([TLS 証明書でサインインする](#tls-証明書でサインインする) を参照)。その後 **接続をテスト** が、何も変更せずに、マシンがサインインして OneUptime の BAN を読み取れることを確認します。

BAN の作成と終了の仕組み:

- 各ブロックは、`cscli decisions add` と同じ方法で、シナリオ `oneuptime/blocklist` の下に作成される 1 つの BAN の決定です。CrowdSec はこれを手動の決定として保持するため、手動の決定を共有していない限り、CrowdSec の Central API と共有されることはありません。OneUptime が読み取って削除するのは自身の BAN だけで、人や CrowdSec が作成したものには触れません。
- 終了日時のあるブロックは、まさにその日時までの BAN で、その時点で CrowdSec が、OneUptime から到達できるかどうかにかかわらず、自ら解除します。解除されるまで続くブロックは 7 日間の BAN で、残りが 3 日以下になると更新されるため、OneUptime がもう維持しない BAN は 1 週間以内に終わります。
- **解除** は、1 分以内に BAN を削除します。CrowdSec で `cscli decisions delete` やフラッシュによって削除された BAN は、ブロックが続く限り数分以内に再び作成されます。
- CrowdSec の許可リストのいずれかにあるアドレスや範囲は BAN されません。ブロックには、そこでは適用されていないことが許可リストの名前とともに表示され、すでに作成された BAN は、許可リストにアドレスが入った時点で削除されます。
- **信頼済みプロキシ**、ロードバランサー、エッジなど、プロジェクト自身のアドレスは、CrowdSec を含め、どこでもブロックされません。CrowdSec 自身がそのいずれかを BAN したときは、OneUptime がそれを知らせます ([CrowdSec がプロジェクト自身のアドレスを BAN したとき](#crowdsec-がプロジェクト自身のアドレスを-ban-したとき) を参照)。
- ドメイン、URL、ファイルは CrowdSec に送られません。

Local API に到達できないとき、CrowdSec では何も変わりません。保持している BAN はそのまま残り、期限が来れば終わります。**ブロックリスト** の **適用先** には、CrowdSec が各ブロックを最後に保持していた時刻と、それを何として保持しているかが表示され、OneUptime は 1 分後に再試行し、その後は毎回待ち時間を 2 倍にして最大 30 分まで待ちます。新しいブロックは、作成できるようになるまで待ちます。

### CAPTCHA でチャレンジ

チャレンジ (キャンペーンの **このネットワークにチャレンジ**、ケースの **代わりにチャレンジ**、チャレンジする自動対応ポリシー) は、接続で **CAPTCHA でチャレンジ** をオンにすると、CrowdSec での `captcha` の決定になります。BAN と同じように作成、読み戻し、更新、解除されます。CAPTCHA を表示するのは一部のバウンサーだけです。

| バウンサー | `captcha` の決定に対する動作 |
| --- | --- |
| nginx, OpenResty | CAPTCHA プロバイダーのキー (`CAPTCHA_PROVIDER`、`SITE_KEY`、`SECRET_KEY`) を持つと CAPTCHA を表示します。それまでは `FALLBACK_REMEDIATION` の指定どおりに動作します。変更していなければ BAN です。 |
| Traefik | CAPTCHA プロバイダー (`captchaProvider`、`captchaSiteKey`、`captchaSecretKey`) が設定されると CAPTCHA を表示し、それまではアドレスを BAN します。 |
| Cloudflare Worker | `actions` に `captcha` を含む各ゾーンで、Cloudflare Turnstile を表示します。 |
| ファイアウォール | 何もしません。BAN だけを適用し (`supported_decisions_types: [ban]`)、アドレスを通過させます。 |

スイッチがオフの場合、チャレンジは CrowdSec では適用されず、その **適用先** に変更方法が表示されます。チャレンジを保持できない場所ではブロックに切り替える自動対応ポリシーのチャレンジは、そこでは代わりに BAN になります。

### AS 単位のネットワーク

キャンペーンの **このネットワークにチャレンジ** がチャレンジするような、AS 単位のネットワーク全体は、CrowdSec ではスコープ `AS` の決定になり、値は番号だけです (`AS64500` なら `64500`)。**CAPTCHA でチャレンジ** がオンなら CAPTCHA、ネットワークのブロックなら BAN です。アドレスの決定と同じように読み戻し、更新、解除されます。これを適用するのは、Local API に AS の決定を要求するバウンサーだけで、たとえば各リクエストの AS を照合する Cloudflare Worker のバウンサーです。ファイアウォール、nginx、OpenResty、Traefik のバウンサーはアドレスと範囲だけを読み取り、ブロックの **適用先** にそのことが表示されます。

## 独自の CA の背後にある Local API

Local API が独自の CA の署名した証明書を提供している場合 (CrowdSec の `config.yaml` の `api.server.tls.cert_file`)、その CA の証明書を、**認証情報** ステップの **その他の項目** にある **CA 証明書** に貼り付け、`https` で始まる **Local API の URL** を指定します。OneUptime はその CA だけを基準に Local API の証明書を検証し、名前と有効期間も引き続き確認し、検証を省略することはありません。指定しない場合、Local API の証明書は、OneUptime がすべてのリクエストで信頼する CA を基準に検証されます。

### TLS 証明書でサインインする

マシンは、パスワードの代わりに TLS クライアント証明書でサインインできます。CrowdSec の mTLS です。`cscli` コマンドで追加する必要はありません。次の条件を満たすと、Local API は最初のサインイン時に、検証済みのマシンを `<the certificate's CN>@<OneUptime's address>` として作成します。

- `config.yaml` の `api.server.tls.ca_cert_path` が、証明書に署名した CA を指していること。
- 証明書の OU が、`api.server.tls.agents_allowed_ou` に列挙されたものであること。変更していなければ `agent-ou` です。

たとえば、CA の証明書と鍵を使って次のように作成します。

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

`oneuptime.crt` を **クライアント証明書** に、`oneuptime.key` を **クライアント鍵** に貼り付け、**マシン ID** と **マシンのパスワード** は空のままにして保存します。OneUptime はどちらもパスワードと同じように保管します。暗号化され、API から返されることはありません。パスフレーズ付きの鍵は拒否されます。`openssl pkey -in oneuptime.key -out oneuptime-plain.key` でパスフレーズなしで保存してください。**接続をテスト** は、Local API がどのマシンとしてサインインさせたかを示します。

## CrowdSec がプロジェクト自身のアドレスを BAN したとき

OneUptime は、プロジェクトが自身のものとして信頼するアドレス (**信頼済みプロキシ**、ロードバランサー、エッジ、プローブ、およびプロジェクトのレコードが示すアドレス) を、CrowdSec でもどこでもブロックしません。しかし CrowdSec は独自に判断します。自社のプロキシが転送するトラフィックで発動したシナリオがプロキシのアドレスを BAN することがあり、そうなるとすべてのバウンサーがその背後にいる全員を遮断します。

CrowdSec が送信したアラートに、それらのアドレスのいずれかに対する決定 (CrowdSec 自身のもの、人によるもの、リストによるもの) が含まれていると、OneUptime はすぐにそれを知らせます。

- アラートのセキュリティイベントは、`CrowdSec banned your own address 203.0.113.10.` のようにそのことを冒頭に示し、そのアドレスが何であるかを伝えます。その `oneuptime.crowdsec.own_address` 属性がアドレスを示します。
- 接続の **ケースを開く重大度** に関係なく、重大度 High の専用のケースが開かれ、開いている間はそのアドレスに対する後の BAN もそこに加わります。有効になっていない接続はケースを開きません。
- セキュリティ管理者 (いない場合はプロジェクト所有者) に、ケースへのリンクがメールで送られます。

プライベートアドレスが対象になるのは、信頼済みプロキシの範囲など、レコードのいずれかがそれを示している場合だけです。CrowdSec 自身の `crowdsecurity/whitelists` は、既定でプライベートな範囲を除外します。アドレスを保護しているものは、ケースを読む全員が見てよい場合にだけ示されるため、ホストやクラウドリソースの名前は省かれます。

ケースの **対応計画** に対処方法があります。

1. **CrowdSec の BAN を解除** は、誰が行ったものであれ、そのアドレスに対して有効なすべての決定を接続経由で終了させます。**CrowdSec でアドレスをブロック** がオンであれば、プロジェクト所有者、プロジェクト管理者、セキュリティ管理者がワンクリックで実行できます。そうでない場合、ステップは CrowdSec ホストで実行するコマンドを示します。

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. CrowdSec ホストでアドレスを許可リストに追加し (CrowdSec 1.6.8 以降)、二度と BAN されないようにします。追加すると、そのアドレスに対する CrowdSec の決定もすぐに解除されます。

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

アドレスがプロキシのものである場合、CrowdSec がそれを BAN したのは、プロキシのリクエストをプロキシ自身のものとして読み取ったからです。プロキシの背後にある Web サーバーで各リクエストのクライアントアドレス (`X-Forwarded-For`) をログに記録し、CrowdSec がクライアントを判定するようにしてください。

## CrowdSec の決定を読み込む

ソースが **CrowdSec の決定** の [脅威インテリジェンスのフィード](/docs/telemetry/threat-intelligence) は、Local API が保持する決定をそのバウンサーのひとつと同じように読み込み、残りのイベントと照合します。CrowdSec が BAN しているアドレスからのサインイン、VPN セッション、フローは、CrowdSec 自身が見ていなくても一致します。誰が下した決定でも、すべて読み込みます。CrowdSec 自身の検出、Security Engine だけが受け取るコミュニティブロックリスト、Console とそれが購読するブロックリスト、そして `cscli decisions add` を実行した人の決定です。

:::steps
### OneUptime 用のバウンサーを追加する

CrowdSec ホストで OneUptime 専用のバウンサーを追加します。このコマンドがその API キーを出力します。

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

バウンサーのキーは決定を読むことしかできません。別のバウンサーのキーを使い回さないでください。Local API は各バウンサーが決定のどこまで読んだかを記録しているので、1 つのキーを 2 か所で読むと、それぞれがもう一方に送られた分を取りこぼします。

### OneUptime が Local API に到達できるようにする

Local API は、特に指定しない限り `127.0.0.1:8080` で待ち受けます。CrowdSec の `config.yaml` で `api.server.listen_uri` を設定し、Local API を TLS で、または `https` プロキシの背後で提供し、ファイアウォールで OneUptime のアドレスを通します。フィードは Local API の証明書を、OneUptime がすべてのリクエストで信頼する CA を基準に検証し、独自の CA 証明書は受け付けません。独自の CA が署名した Local API は、フィードではなく接続が読み込みます ([独自の CA の背後にある Local API](#独自の-ca-の背後にある-local-api) を参照)。

### フィードを作成する

**製品 → セキュリティイベント → 検出 → 脅威インテリジェンス** を開き、**脅威インテリジェンスのフィードを作成** をクリックし、**CrowdSec の決定** を選び、**Local API の URL** (バウンサーの `api_url` と同じ) と **バウンサーの API キー** を入力します。新しい CrowdSec のフィードは 5 分ごとに読み込まれます。
:::

フィードが決定を読み込む方法:

- バウンサーと同じように、決定ストリーム `GET /v1/decisions/stream` を通じて読み込みます。最初のポーリングと 1 日 1 回は有効なすべての決定を読み (`startup=true`)、その間は前回のポーリング以降に変わったものを読みます。すべての決定 (`dedup=false`) を、アドレスと範囲の両方について要求し、OneUptime 自身の決定は要求しません (`scenarios_not_containing=oneuptime/`)。
- 各決定は、そのシナリオを名前とするインジケーターになり、決定が続く間だけ有効です。決定が終わると、ポーリングの有無にかかわらず一致しなくなります。`cscli decisions delete` で削除された決定は、次のポーリングで一致しなくなります。
- Console のブロックリストが作るような範囲の決定には、その範囲内のすべてのアドレスが一致します。CrowdSec がどこにも適用しないシミュレーション中の決定は読み込みません。
- [CrowdSec でアドレスをブロック](#crowdsec-でアドレスをブロック) がオンのときにシナリオ `oneuptime/blocklist` の下で作成される OneUptime 自身の BAN は、インジケーターとして読み戻されることはありません。そのため、ブロックがインテリジェンスとして戻ってきて、それ自身を再びブロックすることはありません。
- ポーリングが失敗したときは、Local API がすでにバウンサーの読み取り位置を進めている可能性があるため、次のポーリングですべての決定を読み直します。新しい **Local API の URL** や **バウンサーの API キー** を設定した後の最初のポーリングも同様です。

決定は CrowdSec のものです。Security Engine が受け取ったものを自分のツールで使うことはできますが、他に渡すことはできません。フィードのインジケーターは、そのフィード自身のプロジェクトのイベントとだけ照合され、他のプロジェクトと共有されることはありません。

## CrowdSec のブロックリストを読み込む

CrowdSec Console は、組織が購読しているブロックリストを Raw IP List 連携として提供します。1 行に 1 つのアドレスで、ユーザー名とパスワードで保護されています。[脅威インテリジェンスのフィード](/docs/telemetry/threat-intelligence) がそれらを読み込み、イベントと照合します。

1. CrowdSec Console で Raw IP List 連携を作成します。IP 集約 (IP aggregation) はオンのままでかまいません。集約で作られる `198.51.100.0/24` のような範囲には、その範囲内のすべてのアドレスが一致します。その連携のエンドポイント、ユーザー名、パスワードをコピーします。
2. OneUptime で **製品 → セキュリティイベント → 検出 → 脅威インテリジェンス** を開き、**脅威インテリジェンスのフィードを作成** をクリックし、**インジケーターのリスト** を選びます。
3. エンドポイントを **リストの URL** に貼り付け、**サインイン** で **ユーザー名とパスワード** を選び、両方を貼り付けます。1 日 1 回のダウンロードしか許可されない CrowdSec の Community プランでは、**ポーリング間隔（分）** を `1440` に設定します。

リストは CrowdSec のものです。自分のツールで使うことはできますが、他に渡すことはできません。OneUptime は独自のリストを提供しません。

## 接続をテスト

接続の行にある **接続をテスト** と、フォームの **これらの設定をテスト** は、バックグラウンド worker ではなく API プロセスで実行されます。次のチェックを順に実行します。

| チェック | 確認内容 |
| --- | --- |
| **構成** | 設定がすべて空であるか、Local API と一台のマシン (ID とパスワード、またはクライアント証明書と鍵) を指定していて、形式が正しいこと。各証明書は PEM 形式で、クライアント鍵はその証明書のものであり、`https` で使われること。これが失敗した場合は何にも接続しません。 |
| **Reach CrowdSec's Local API** | `GET /health` が応答し、`https` の場合はその証明書が有効であること。**CA 証明書** を指定した場合は、それによって署名されていること。Local API が設定されていない場合、チェックは接続がアラートを受信するだけであることを伝え、次の三つは実行されません。 |
| **Sign in to the Local API** | `POST /v1/watchers/login` がマシンとそのパスワード、またはそのクライアント証明書を受け付け、サインインしたマシンを示すこと。 |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` が応答すること、および許可リストに含まれるアドレスと範囲の数。許可リストを持たない 1.6.8 より古い Local API は合格します。 |
| **Block with CrowdSec** | **CrowdSec でアドレスをブロック** がオンの場合のみ。マシンが OneUptime の決定を読み戻せること、および有効な決定の数。何も変更しません。 |
| **Background workers**, **Security event storage** | OneUptime 側の状態。ブロックを CrowdSec に反映する Worker キューのジョブをプロセスが取得していること、および CrowdSec のアラートを保存するセキュリティイベントのストアが応答すること。 |
| **Alerts received** | 保存済みの接続について、最後のアラートが届いた時刻。まだ届いていない場合は警告になり、テストアラートの送信方法が示されます。 |

テストが BAN や削除を行うことはありません。**レポートをコピー** は、チェックリストをパスワードやトークンを含まない JSON としてコピーします。

## トラブルシューティング

接続の **ヘルス** は、最初のアラートが届くまで **アラート待ち**、その後は次のアラートまでどれだけ時間がかかっても **アラート受信中** と表示されます。**ケース一時停止中** は、接続が有効になっていないことを意味します。CrowdSec はプラグインが受け取った応答を自身のログ `/var/log/crowdsec.log` に `HTTP server returned non 200 status code` として書き込みます。

:::details アラートが届かない
- `sudo cscli notifications list` を実行します。`oneuptime` が一覧にあり、プロファイルで有効になっている必要があります。どのプロファイルにも指定されていない通知は何も送信しません。
- `401`: `x-oneuptime-token` の取り込みキーがない、誤っている、または期限切れです。`422`: キーがオフになっています。**アラートを送信** でキーを選び、通知をコピーし直します。
- `400`: アドレスがこのプロジェクトの CrowdSec 接続を指していません。接続の **アラートを送信** からアドレスをコピーします。アドレスの末尾は接続の ID です。
- ログに何もない: CrowdSec ホストから OneUptime に到達できません。そのホストからの送信 HTTPS と、そのプロキシを確認します。
:::

:::details 接続テストが Reach CrowdSec's Local API で失敗する
`CrowdSec Local API health check could not be completed` は、何も応答しなかったことを意味します。Local API は既定で `127.0.0.1` で待ち受けるため、`api.server.listen_uri` とファイアウォールが許可するまで OneUptime は到達できません。`http` で応答しているという警告は、マシンのパスワードが暗号化されずにネットワークを通ることを意味します。Local API を TLS で提供するか、その前に `https` プロキシを置いてください。
:::

:::details 接続テストが Sign in to the Local API で失敗する
`CrowdSec Local API login failed (HTTP 401)` の末尾には対処法が示されます。`sudo cscli machines list` でマシン ID とパスワードを確認するか、まだ検証されていないマシンを `sudo cscli machines validate oneuptime` で検証するか、パスワードでサインインするマシンを追加します。新しいパスワードは **認証情報を更新** で保存します。

クライアント証明書の場合、失敗の内容は Local API が求めていたものを示します。`api.server.tls.agents_allowed_ou` に列挙された OU、`api.server.tls.ca_cert_path` の CA が署名した証明書、または同じ名前でパスワードを使ってサインインするマシンがないこと、のいずれかです。[TLS 証明書でサインインする](#tls-証明書でサインインする) のとおりに証明書を作り直すか、Local API の `config.yaml` を変更してください。
:::

:::details 証明書が拒否される
`The Local API's certificate is signed by a CA OneUptime does not trust`: `api.server.tls.cert_file` に署名した CA の証明書を **CA 証明書** に貼り付けます。接続にすでに証明書がある場合、それはその CA のものではありません。正しいものを貼り付けてください。期限切れの証明書、まだ有効でない証明書、**Local API の URL** の名前用ではない証明書は、その旨が示されます。証明書を更新するか、両方の時計を確認するか、証明書に記載された名前で Local API に接続してください。OneUptime が検証を省略することはありません。

`The Local API refused the client certificate`: `api.server.tls.ca_cert_path` の CA で署名するか、期限切れや失効の場合は新しく作成してください。パスフレーズ付きの鍵や、その証明書のものではない鍵は、どこにも接続する前に拒否されます。
:::

:::details ブロックが CrowdSec で適用されない
その **適用先** にカーソルを合わせます。アドレスを含む許可リスト、**CAPTCHA でチャレンジ** がオフの間は CrowdSec が適用しないチャレンジ、または Local API のエラーが示されます。CrowdSec が保持しているブロックには、それを何として保持しているかと、適用しないバウンサーが示されます。CAPTCHA はファイアウォールのバウンサーでは表示されず、AS 単位のネットワークは AS の決定を読み取るバウンサーだけが適用します。Local API に到達できない間も OneUptime は再試行を続け、CrowdSec がすでに保持している BAN は有効なままです。
:::

:::details CrowdSec の決定のフィードの最終エラーに、Local API がバウンサーの API キーを拒否したと出る
`HTTP 403: {"message":"access forbidden"}`: Local API はそのキーを持つバウンサーを知りません。`sudo cscli bouncers list` で確認し、`sudo cscli bouncers add oneuptime-threat-intel` でバウンサーを追加し、そのキーをフィードの **認証情報を更新** で保存します。`could not be reached` は、OneUptime が **Local API の URL** に到達できないことを意味します。[CrowdSec の決定を読み込む](#crowdsec-の決定を読み込む) を参照してください。
:::

:::details CrowdSec はアラートを送信するが、何も保存されない
OneUptime は、CrowdSec が送信したものを、それを届けたリクエストの中で保存します。バックグラウンド worker が動いているかどうかには関係なく、後から保存されるものはありません。アラートを保存できないときは `Retry-After` 付きの `503` を返し、**接続をテスト** では **Security event storage** のチェックが失敗します。セルフホスト環境では、ClickHouse が動いていて、アプリから到達できることを確認してください。
:::

## 次のステップ

:::cards
- [セキュリティイベント](/docs/telemetry/security-events): CrowdSec が送信したものを検索、相関付けし、アラートを出します。
- [セキュリティケース](/docs/telemetry/security-cases): CrowdSec の検出が開いたケースに対応し、そこからブロックします。
- [脅威インテリジェンス](/docs/telemetry/threat-intelligence): イベントを CrowdSec の決定およびブロックリストと照合します。
- [インテグレーションの概要](/docs/integrations/index): 接続できるその他のツール。
:::
