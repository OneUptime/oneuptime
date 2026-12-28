# エアギャップ環境のSMSと通話

外向きのインターネット接続が一切ないエアギャップ環境、機密ネットワーク、制限付きプライベートネットワークの中で、オンコールの SMS、ページャー、対話型音声通話のアラートを運用できます。OneUptime には、オンプレミスのセルラーモデム、通信事業者向け SMSC、病院向けページャー、ローカル SIP PBX のためのネイティブプロトコルが組み込まれています。

:::cards
- [アーキテクチャ](#アーキテクチャ): クラウド API を使わずにオフラインの SMS と音声通話がオンコール担当者へ届く仕組み。
- [ハードウェア SMS ゲートウェイ](#ハードウェア-sms-ゲートウェイ): SMSEagle や Teltonika RUTOS セルラールーター経由で SMS 送信と通話を行います。
- [ネイティブ SMPP v3.4](#ネイティブ-smpp-v34): TCP または TLS 経由で社内またはキャリアの SMSC に直接接続します。
- [ネイティブ SNPP ページャー](#ネイティブ-snpp-ページャー): RFC 1861 準拠のオンプレミス呼び出し端末で担当者を呼び出します。
- [オフライン SIP Voice Gateway](#オフライン-sip-voice-gateway): Wazo Platform、Asterisk、FreePBX、Cisco CUCM、Avaya 経由で対話型 DTMF 通話を発信します。
:::

## アーキテクチャ

エアギャップネットワークでは、OneUptime はオフラインの SMS またはページャーの伝送方式と、スタンドアロンの **SIP Voice Gateway** コンテナー（`oneuptime/sip-voice-gateway`）を組み合わせます。すべてのネットワークホップはプライベート LAN または VPC 内に収まり、音声合成は Piper ONNX または eSpeak-NG によりすべてローカルで実行されます。

```mermaid title="エアギャップ環境のSMSと音声アラート"
flowchart TB
    App["OneUptime アプリ"]
    Smpp["SMPP SMSC または<br/>SMSEagle モデム"]
    SipGw["SIP 音声ゲートウェイ<br/>オフライン Piper TTS"]
    Pbx["オンプレミス SIP PBX<br/>Asterisk / CUCM"]
    Phone["オンコール電話<br/>SMS と音声"]
    App -->|"SMPP または HTTP"| Smpp
    App -->|"署名付き HTTP"| SipGw
    SipGw -->|"SIP と G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## ハードウェア SMS ゲートウェイ

**HTTP テンプレート** プロバイダーを使用すると、HTTP またはプライベート CA の HTTPS 経由でオンプレミスのセルラーハードウェアゲートウェイと直接通信できます。

- **SMSEagle**（NXS、MHD、LXS アプライアンス）: `SMSEagle` プリセットを選び、アプライアンスの URL（例: `https://10.0.0.25`）と API アクセストークンを入力します。SMS（`api/v2/messages/sms`）と TTS/着信音声通話（`api/v2/calls/tts`）の両方に対応しています。
- **Teltonika RUTOS**（RUT241、RUT956、RUTX11 セルラールーター）: `Teltonika` プリセットを選び、ルーターのアドレスと認証情報を入力します。
- **カスタム HTTP / REST アプライアンス**: 変数 `{{to}}`、`{{message}}`、`{{from}}`、`{{acknowledgeUrl}}`、`{{escalateUrl}}`、`{{resolveUrl}}` を使って、独自の URL、ヘッダー、メソッド、JSON またはフォーム本文のテンプレートを定義できます。

社内の自己署名証明書を使う場合は、内部 CA 証明書を **カスタムCA証明書**（`customCaPem`）に貼り付けます。すべてのリクエストは、OneUptime の DNS 固定型プライベート HTTP クライアント経由でプライベートネットワーク内にとどまります。

## ネイティブ SMPP v3.4

OneUptime の SMPP v3.4 トランシーバークライアントを使い、社内エンタープライズ SMSC、プライベート LTE/5G コア、またはキャリアの MPLS バインドへ直接接続します。

- カスタム内部 CA の PEM 検証を伴う TCP および TLS に対応しています。`port` がない場合、OneUptime は TLS でも `2775` に接続します。SMSC が `2776` など別のポートで TLS を受け付ける場合は、`port` を設定してください。
- GSM-7 と UCS-2 Unicode のエンコーディングを自動でネゴシエートし、長文のアラートをマルチパートの UDH 連結セグメントに分割します。
- `enquire_link` キープアライブで永続的なプール済みバインドを維持し、リアルタイムの `deliver_sm` 配信レシート（DLR）を解析して `SmsLog` とオンコールタイムラインを更新します。

**Admin Dashboard > 設定 > 通話とSMS** で **SMPP** を選択し、`host`、`port`、`useTls`、`systemId`、`password`、`fromNumber`、および任意の `customCaPem` を設定します。

## ネイティブ SNPP ページャー

オンプレミスの呼び出し端末（Spok、Amcom、PageGate）を運用する病院、製造現場、ユーティリティ施設では、**SMSプロバイダー** カードで **SNPP (ページャー)** を選択します。

- TCP（ポート `444`）または TLS 上で RFC 1861 Level 1/2（`PAGE`、`MESS`、`SEND`、`QUIT`、および任意の `LOGI` 認証と `LEVE` 優先度）を実装しています。
- 各担当者の通知用電話番号に設定された数字または英数字のページャー ID にルーティングします。

## オフライン SIP Voice Gateway

スタンドアロンの **SIP Voice Gateway**（`rust/crates/ou-sip-gateway`）は、クラウド TTS や CPaaS を一切呼び出すことなく、オンプレミスのあらゆる SIP PBX（Wazo Platform、Asterisk、FreePBX、Cisco CUCM、Avaya Aura、3CX、FreeSWITCH、Kamailio）を完全な対話型 OneUptime 音声プロバイダーに変えます。

- **シグナリング:** UDP、TCP、または TLS 上の RFC 3261 SIP。RFC 2617 MD5 および RFC 7616 SHA-256 ダイジェスト認証に対応しています。
- **メディア:** RFC 3550 8 kHz G.711 PCMU（`PT 0`）および PCMA（`PT 8`）による RTP ストリーミング。 ゲートウェイが扱えるのは G.711 だけなので、PBX はこの 2 つの形式のどちらかを提示する必要があります。どちらもない通話は拒否され、提示された形式がログに記録されます。
- **呼び出し時間:** 呼び出された人の電話は 30 秒間鳴ります。その間に誰も応答しない場合、ゲートウェイは呼び出しを止め、応答がなかったことを OneUptime に伝えます。
- **対話型 DTMF:** RFC 4733 `telephone-event` パケットとインバンドの Goertzel 音声トーンの両方を検出し、再生中の即時割り込み（バージイン）に対応します（`1` 確認応答、`2` エスカレーション、`3` 解決）。電話は、インシデントが確認されたことや、解決する権限がないことなど、キーを押した結果を伝えてから切れます。何も割り当てられていないキーの場合は、そのことを伝えてもう一度たずねます（最大 2 回）。誰もキーを押さないと、すべてをもう一度伝えます。
- **オフライン音声合成:** `/voices` にマウントされたローカルの Piper ONNX ニューラル音声モデルが話せる言語にはそれを使用し、それ以外の言語には組み込みの eSpeak-NG を使用します。どちらも相手の言語を読めない場合、通話は英語で話します。
- **認証:** すべての `/call`、`/test`、アクションリンク、通話ステータス Webhook のリクエストは HMAC-SHA256（`X-OneUptime-Signature`）で署名されます。

### SIP Voice Gateway をデプロイする

:::tabs
@tab Docker Compose
```bash title="config.env"
COMPOSE_PROFILES=sip-voice-gateway

# SIP Voice Gateway container settings
SIP_VOICE_GATEWAY_SECRET=replace-with-random-hmac-secret
SIP_PBX_HOST=10.0.0.10
SIP_PBX_PORT=5060
SIP_TRANSPORT=udp
SIP_USERNAME=oneuptime-trunk
SIP_PASSWORD=replace-with-sip-password
SIP_FROM_NUMBER=+14155550100

# Route OneUptime voice calls to the sidecar
GLOBAL_CALL_PROVIDER=sip-voice-gateway
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"sharedSecret":"replace-with-random-hmac-secret"}'
```
@tab Kubernetes
```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  existingSecret:
    name: oneuptime-sip-gateway-secret
    gatewaySecretKey: gatewaySecret
    sipPasswordKey: sipPassword
  sip:
    pbxHost: "10.0.0.10"
    pbxPort: 5060
    transport: udp
    username: "oneuptime-trunk"
    fromNumber: "+14155550100"
  tts:
    engine: auto
    # Optional PVC containing offline Piper .onnx voice models mounted at /voices
    voicesPvcName: ""
  rtp:
    portMin: 10000
    portMax: 10200
    hostNetwork: false

callProvider:
  provider: "sip-voice-gateway"
  configJson: '{"gatewayUrl":"http://oneuptime-sip-voice-gateway:3500","fromNumber":"+14155550100"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

> [!TIP]
> SIP PBX が Kubernetes クラスターの外部で動作しており、NAT なしの直接的な双方向 UDP RTP メディアを必要とする場合は、`sipVoiceGateway.rtp.hostNetwork: true` を設定し、`sipVoiceGateway.sip.localIp` に PBX から到達可能なノード IP を設定してください。

> [!NOTE]
> 1 件の通話は音声用ポート範囲のうち 2 つのポートを使うため、デフォルトの範囲（10000 から 10200）では同時に 101 件まで通話できます。それより多くの人に同時に電話をかけると、次の通話はポートが空くのを最長 1 分待ちます。その後は空いている別のポートを使いますが、この範囲だけを通すファイアウォールがあると、音声が届かないことがあります。範囲を広げるには、`sipVoiceGateway.rtp.portMin` と `sipVoiceGateway.rtp.portMax`、または `config.env` の `SIP_RTP_PORT_MIN` と `SIP_RTP_PORT_MAX` を設定してください。

> [!IMPORTANT]
> 音声用ポート（10000 から 10200）に到達する必要があるのは PBX だけです。ファイアウォールでは、これらのポートを PBX のアドレスにだけ開いてください。PBX が電話機に音声を直接送らせる場合（direct media）は、電話機のアドレスにも開きます。ゲートウェイは、PBX が通話ごとに指定したアドレスからの音声とキー操作だけを受け付けます。アドレス変換（NAT）がある場合は、実際のアドレスを通話の開始時に一度だけ学習します。それ以外のものを破棄したときは、通話ごとに一度ログに記録します。PBX が音声を暗号化できる場合は、`config.env` で `SIP_SRTP_MODE=required` を設定するか、`sipVoiceGateway.sip.srtpMode: required` を設定してください。

### オフラインの Piper ニューラル音声をインストールする

コンテナイメージには **Piper ONNX** ニューラル TTS バイナリ（`piper`）と **eSpeak-NG** の両方が同梱されており、実行時のダウンロードなしでオフライン音声通話がすぐに動作します。eSpeak-NG から自然な多言語ニューラル音声（フランス語 `fr_FR`、ドイツ語 `de_DE`、英語 `en_US` など）に切り替えるには、ペアの `.onnx` と `.onnx.json` ファイルを `/voices` に配置します。

1. インターネット接続されたステージングホストで音声パックのペアをダウンロードします（各 `.onnx` モデルには対応する `.onnx.json` サイドカーが必要です）。

```bash title="Stage multilingual Piper voices"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. `./piper-voices` をエアギャップ環境へ転送し、`sipVoiceGateway.tts.voicesPvcName` で指定する Kubernetes PersistentVolumeClaim に配置します（Docker Compose の場合は `sip-voice-gateway-voices` ボリュームへコピーします。小規模な音声パックは ConfigMap でもマウントできます）。

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. ゲートウェイコンテナの `GET /voices` が `"activeEngine": "piper"`、`"piperBinaryAvailable": true`、配置した `piperVoices`、空の `orphanedPiperVoices` を返し、`warning` が出ないことを確認します。OneUptime は各通話の言語（`fr-FR`、`de-DE`、`en-US` など）を対応する音声ファイルへ自動的にルーティングします。

### 通話の言語

OneUptime は、ゲートウェイが読み上げる内容を、電話を受ける人の言語と英語の両方で伝えます。ゲートウェイは、ある言語を別の言語の音声で読み上げることはありません。各エンジンが話す OneUptime の言語は次のとおりです。

- **Piper** は、その言語の音声をインストールすると話せるようになります。音声があるのは Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`) です。
- **eSpeak-NG** は音声ファイルを必要としません。漢字を読めない日本語を除き、OneUptime のすべての言語を話します。
- **日本語**では、通話は英語で話します。Piper には日本語の音声がありますが、イメージに含まれるものより新しい Piper が必要です。

音声ファイルが壊れている、ディスクがいっぱいであるなどの理由でどちらのエンジンも話せない場合、ゲートウェイは電話をかけません。呼び出しのログに理由が記録され、オンコールポリシーは次へ進みます。音声が再び使えるようになるまで、`GET /voices` は `warning` に、`GET /healthz` は `ttsWarning` に理由を示します。

### SIP REGISTER トランク登録

デフォルト（`SIP_REGISTER_ENABLED=false`）では、SIP Voice Gateway は静的 IP ピアトランクとして動作します。**Wazo Platform**、**Asterisk / FreePBX**、**3CX**、**Cisco CUCM**、または **FreeSWITCH** など、アクティブな RFC 3261 `REGISTER` バインディングを必要とする PBX（または NAT 配下の登録済み SIP アカウントに着信 DID をルーティングする環境）では、トランク登録を有効にします。

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "wazo.internal.gov"
    pbxPort: 5061
    transport: tls
    username: "oneuptime-trunk"
    register:
      enabled: true
      expiresSeconds: 300
      authUsername: "oneuptime-trunk" # optional override when Auth ID differs from username
      contactHost: "" # optional public/NodePort IP for inbound DID routing
```

Docker Compose では、`config.env` に `SIP_REGISTER_ENABLED=true`、`SIP_REGISTER_EXPIRES=300`、および必要に応じて `SIP_AUTH_USERNAME` と `SIP_PUBLIC_HOST` を設定します。現在の登録状態（`disabled`、`registering`、`registered`、`failed`）、有効期限、および劣化状態は `GET /healthz` と `POST /test` に報告され、シャットダウン時には `Expires: 0` で正常に登録解除されます。

### OneUptime がゲートウェイに応答しないとき

アップグレード中など、OneUptime が再起動している間、ゲートウェイは 30 秒間問い合わせを繰り返します。発信者にはそのまま待つよう案内が流れ、OneUptime が応答するとすぐにつながります。

その間に応答がないと、発信者には、通話をつなげないので後でかけ直すよう案内が流れます。ゲートウェイは、OneUptime が再び応答したときに、最長 1 日の間、その通話を報告し、ポリシーの所有者に不在着信が知らされます。その前にゲートウェイ自体が再起動すると、この報告は失われます。その場合、通話の記録はゲートウェイのログにだけ残ります。

停止するゲートウェイは新しい通話を受けず、進行中の通話は最長 1 分間続けさせます。Docker Compose と Helm チャートは 90 秒を与えます。Kubernetes では `sipVoiceGateway.terminationGracePeriodSeconds` でこの時間を変えられます。

### 暗号化音声メディア（SDES-SRTP）

SIP over TLS（`transport: tls`）に加えて、SIP Voice Gateway は **RFC 3711 / RFC 4568 SDES-SRTP**（`AES_CM_128_HMAC_SHA1_80` および `AES_CM_128_HMAC_SHA1_32`）をサポートし、発信通話および着信 B2BUA ブリッジの両方で G.711 音声と RFC 4733 DTMF 信号をエンドツーエンドで暗号化します。

- `off`（デフォルト）：最大限の後方互換性を保つための非暗号化 `RTP/AVP`。
- `optional`：機会的に SDES-SRTP を提示し、相手側が非対応の場合は `RTP/AVP` にフォールバックします。
- `required`：`RTP/SAVP` のみを提示し、非暗号化のピアを `488 Not Acceptable Here` で拒否します。

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Docker Compose では `config.env` に `SIP_SRTP_MODE=required`（または `optional`）を設定します。インラインの `a=crypto` マスターキーはログやエラーメッセージから自動的にマスクされます。

## OAuth2 とトークン交換による認証（HTTP テンプレート）

社内の SMS または音声ゲートウェイが、長期間有効な固定の API キーを認めない場合（たとえば **Keycloak**、**Authentik**、**Wazo `wazo-auth`** の背後にあるゲートウェイ）は、**HTTP テンプレート** プロバイダーの **詳細** セクションを開き、**トークン認証**（`tokenAuthMode`）を次のどちらかに設定します。

- **OAuth 2.0 クライアント認証情報**（`oauth2-client-credentials`）: `oauth2ClientId` と暗号化された `oauth2ClientSecret`（必要なら `oauth2Scope` も）を、`tokenUrl` で `application/x-www-form-urlencoded` または `application/json` によってトークンに交換します。
- **カスタムログインエンドポイント**（`custom-login`）: 独自の JSON またはフォームの内容（`tokenBodyTemplate`）か HTTP Basic の認証情報を `tokenUrl` に送り、任意の深さの JSON パス（`tokenResponseJsonPath`、例: `data.token`）からセッショントークンを取り出します。

トークンはプロバイダーの設定ごとにキャッシュされ、期限の 30 秒前に更新されます。多数のアラートが同時に来ても、トークンのリクエストは 1 回で済みます。SMS または通話のエンドポイントが HTTP `401` を返すと、キャッシュされたトークンは自動的に破棄され、1 回だけ再試行されます。トークンのリクエストはすべて `customCaPem` とクラスターの `ssl.trustedCaBundle` に従い、クライアントシークレットも発行されたトークンも、ログとエラーメッセージから取り除かれます。

```json title="Keycloak OAuth 2.0 client_credentials example (providerConfig)"
{
  "url": "https://sms-api.internal.example.com/v1/messages",
  "tokenAuthMode": "oauth2-client-credentials",
  "tokenUrl": "https://keycloak.internal.example.com/realms/ops/protocol/openid-connect/token",
  "oauth2ClientId": "oneuptime-sms",
  "oauth2Scope": "sms:send",
  "tokenHeaderName": "Authorization",
  "tokenHeaderPrefix": "Bearer "
}
```

```json title="Wazo wazo-auth custom-login example (providerConfig)"
{
  "url": "https://wazo.internal.example.com/api/chatd/1.0/sms",
  "authUsername": "oneuptime-bot",
  "tokenAuthMode": "custom-login",
  "tokenUrl": "https://wazo.internal.example.com/api/auth/0.1/token",
  "tokenContentType": "application/json",
  "tokenBodyTemplate": "{\"backend\":\"wazo_user\",\"expiration\":3600}",
  "tokenResponseJsonPath": "data.token",
  "tokenExpiresInJsonPath": "data.expires_in",
  "tokenHeaderName": "X-Auth-Token",
  "tokenHeaderPrefix": ""
}
```

## 次のステップ

:::cards
- [SMSおよび通話プロバイダー](/docs/self-hosted/sms-and-call-providers): クラウドおよびセルフホストの全 13 プロバイダーと組み合わせルーティングを比較します。
- [エアギャップ環境へのインストール](/docs/installation/air-gapped): OneUptime コンテナーイメージをオフライン環境向けにバンドルしてミラーリングします。
- [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access): 内部エンドポイント向けの許可リストとカスタム CA を設定します。
- [SMS・通話ゲートウェイ](/docs/self-hosted/sms-and-call-gateway): 必要に応じてカスタム JSON Webhook アダプターを構築します。
:::
