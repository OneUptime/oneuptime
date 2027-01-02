# プッシュ通知

OneUptime は、スマートフォンでは **OneUptime On-Call** モバイルアプリを通じて、ブラウザーでは Web Push を通じて人を呼び出します。モバイルのプッシュは **Expo Push** で配信されます。セルフホストのインスタンスは既定で OneUptime のプッシュリレーを経由して送信するため、リレーへの外向きのネットワークアクセスがあればよく、Expo、Apple、Google の独自の認証情報は不要です。

:::cards
- [プッシュの送信方法を選ぶ](#セルフホストの設定): プッシュリレー、または独自の Expo アクセストークン。
- [ファイアウォールを開ける](#ネットワークアクセス): サーバーと利用者のデバイスが到達するアドレス。
- [サイレントモードでも鳴らす](#重大なオンコールアラート-サイレントモードを上書き): 消音中のスマートフォンでもオンコールの呼び出しを鳴らします。
- [届かないプッシュを直す](#トラブルシューティング): Expo の各エラーの意味。
- [プッシュをオフにする](#サーバー全体でプッシュをオフにする): Expo、リレー、ブラウザーを通じて何も送信しません。
- [Google のないスマートフォンを呼び出す](#unifiedpush-によるエアギャップ環境のプッシュ): ntfy などのプッシュアプリを使い、自分のネットワークの中で届けます。
:::

## 仕組み

```mermaid title="プッシュがスマートフォンやブラウザーに届くまで"
flowchart TB
    Server["あなたの<br/>OneUptime サーバー"]
    Relay["OneUptime の<br/>プッシュリレー"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["OneUptime On-Call<br/>アプリ"]
    PushService["ブラウザーの<br/>プッシュサービス"]
    Browser["ブラウザー"]
    Server -->|"EXPO_ACCESS_TOKEN なし"| Relay
    Server -->|"EXPO_ACCESS_TOKEN あり"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

OneUptime のモバイルアプリは、Expo Push トークンをバックエンドに登録します。バックエンドは OneUptime のプッシュリレーを経由して通知を送信し、`EXPO_ACCESS_TOKEN` が設定されている場合は Expo に直接送信します。Expo はメッセージを Apple APNs または Google FCM に転送し、デバイスに届けます。

Web のプッシュ通知は引き続き VAPID キーと Web Push プロトコルを使います。

## セルフホストの設定

公式のモバイルアプリと既定のリレーを使う場合、サーバーに Expo の認証情報は不要です。Expo から直接配信するには、アプリの Expo プロジェクトに合った認証情報で `EXPO_ACCESS_TOKEN` を設定します。Web Push には VAPID のキーペアが必要で、OneUptime は自分でキーペアを作成します。

| 変数 | Helm の値 | 既定値 | 役割 |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | `EXPO_ACCESS_TOKEN` が未設定の間、モバイルのプッシュを送る先。 |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | 空 | Expo プロジェクトのトークンを使い、モバイルのプッシュを Expo に直接送ります。 |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | 空 | このサーバーの `EXPO_ACCESS_TOKEN` で、ほかの OneUptime サーバーのモバイルのプッシュをリレーします。空の場合は、`BILLING_ENABLED` が `true` のときだけオンです。 |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | 空 | ブラウザーが購読に使うキーペアの公開側。 |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | 空 | すべての Web Push に署名する秘密側。 |
| `VAPID_SUBJECT` | `vapid.subject` | 空 | ブラウザーのプッシュサービスがあなたに連絡できる連絡先アドレス。`https://` のアドレス、または `mailto:` とメールアドレスです。空の場合は `https://` と `HOST` になります。 |

両方のキーが空の間は、OneUptime がキーペアを自分で作成します。`npm start` は `config.env` にキーペアを書き込み、Kubernetes などそれ以外の環境では、OneUptime が初回起動時にキーペアを作成して、秘密鍵を暗号化したうえでデータベースに保管します。独自のキーペアを使うには、両方のキーを設定してください。キーペアは保管してください。あるキーペアで購読したブラウザーは、キーペアが変わるとプッシュを受け取れなくなります。

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details 秘密鍵を Secret に保管する
`vapid.privateKey` では、秘密鍵がリリースの値に保持され、Helm はその値をリビジョンごとに保存します。秘密鍵を値に含めないようにするには、OneUptime の namespace にある Kubernetes の Secret に `privateKey` として秘密鍵を格納し、代わりにその Secret の名前を指定します:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

`vapid.privateKey` と `vapid.existingSecret.name` は、どちらか一方だけを設定してください。チャートは両方の同時指定を拒否します。Secret で秘密鍵を別のキー名で格納している場合は、そのキー名を `vapid.existingSecret.privateKeyKey` に指定します。公開鍵は `vapid.publicKey` のままです。どのブラウザーにも渡される値だからです。
:::
:::

## ネットワークアクセス

| 方向 | 宛先 | プロトコル / ポート | 必要になる場合 |
| --- | --- | --- | --- |
| OneUptime → 既定のプッシュリレー | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | `EXPO_ACCESS_TOKEN` が未設定のときのモバイルのプッシュ。 |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | `EXPO_ACCESS_TOKEN` が設定されているときの直接のモバイルのプッシュ。 |
| OneUptime → ブラウザーのプッシュサービス | ブラウザーのプッシュ購読に保存された HTTPS エンドポイント | HTTPS / 通常は TCP 443 | Web Push。 |
| モバイルアプリまたはブラウザー → OneUptime | あなたの OneUptime のホスト名 | HTTPS / TCP 443 | サインイン、デバイスの登録、通知リンクを開く操作。 |
| OneUptime とスマートフォン → UnifiedPush 用のプッシュサーバー | 自分で運用するプッシュサーバーのアドレス | HTTPS または HTTP / プッシュサーバーのポート | UnifiedPush による Android スマートフォンへのプッシュ。 |

`PUSH_NOTIFICATION_RELAY_URL` を変更する場合は、その宛先のホスト名と設定したポートを許可してください。独自のリレーは OneUptime のリレー API を実装する必要があります。これらの既定値と、リレーと直接配信の切り替えは、[OneUptime の設定](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) と [プッシュサービス](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs) で定義されています。Expo への直接のリクエストは、[Expo の送信ガイド](https://docs.expo.dev/push-notifications/sending-notifications/) に記載されたエンドポイントを使います。OneUptime は、`/send` の代わりに `/receipts` を付けた同じアドレスで、リレーから配信の受領確認を読み取ります。このルートを持たないリレーでもプッシュは配信されますが、その場合、アプリが削除されたデバイスに気づくのは、以後そのデバイスへのプッシュが拒否されたときだけです。

セルフホストの OneUptime サーバーがほかのサーバーのプッシュをリレーするのは、`PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` と自身の `EXPO_ACCESS_TOKEN` がある場合だけです。この設定がなければ、そのアドレスに 404 で応答します。ほかの OneUptime サーバーが送信に使うサーバーでだけ有効にし、そのアドレスにはそれらのサーバーだけが届くようにしてください。

Web Push では、チームが使うブラウザーの実際の購読エンドポイントのホストを許可してください。OneUptime は `fcm.googleapis.com`、`android.googleapis.com`、`jmt17.google.com`、`push.services.mozilla.com`、`notify.windows.com`、`push.apple.com` を、それぞれのサブドメインも含めて受け付けます。典型的な例は `updates.push.services.mozilla.com` と `web.push.apple.com` です。宛先は [ブラウザーのプッシュ購読](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) が提供します。Expo や OneUptime のリレーだけを許可しても Web Push は有効になりません。

通知を送信する OneUptime のプロセスから、DNS の名前解決と外向きの TLS を許可してください。そのトラストストアは宛先の証明書を検証できる必要があり、プロキシは対話的な認証なしで API リクエストを通す必要があります。プッシュのプロバイダーが OneUptime サーバーの Webhook を呼び出すことはないため、利用者のデバイスが VPN などのプライベート接続でアクセスできるなら、サーバーはプライベートのままで構いません。リレーや外部のプッシュサービスにアクセスできないサーバーは、これらの通知を配信できません。

デバイスの接続性は別の要件です。iOS のデバイスには APNs へのアクセスが必要で、通常は TCP 5223、フォールバックとして TCP 443 を使います。宛先の範囲は [Apple の最新のネットワーク要件](https://support.apple.com/en-us/102266) を参照してください。Android のデバイスには TCP 5228–5230 と 443 で FCM へのアクセスが必要です。[Google の最新のホストとファイアウォールのガイダンス](https://firebase.google.com/docs/cloud-messaging/network-configuration) を使ってください。これらのデバイスのポートを OneUptime で受信用に開く必要はなく、サーバー側のモバイル配信は APNs/FCM に直接接続するのではなく、リレーまたは Expo を使います。

:::steps
1. 通知を送信するコンテナーまたは Pod から、配信方式の宛先 (リレー、Expo、ブラウザーのプッシュサービス) への DNS と HTTPS を確認します。
2. **ユーザー設定 > 通知方法 > プッシュ通知** から **テスト通知** でテストを送り、登録済みのデバイスに届くことを確認します。Web Push はブラウザーごとに個別にテストします。
3. OneUptime のログでリレー、Expo、Web Push のエラーを確認します。API への送信に成功しただけでは、デバイスへの配信は確認できません。
:::

モバイルのプッシュについては、OneUptime は各プッシュの約 15 分後に Expo の配信の受領確認も読み取ります。デバイスに届かなかったプッシュは、プッシュのログで未配信と表示され、オンコールの呼び出しであればオンコールのタイムラインにも表示されます。

## テストプッシュを送る

マスター管理者は、サーバー側からプッシュを確認できます。**Admin Dashboard > 設定 > プッシュ通知** の **テストプッシュを送信** は、その管理者が登録した電話とブラウザーにだけテストプッシュを送ります。何も送れない場合は、プッシュがオフになっている、何も登録されていない、ブラウザー用の VAPID キーがサーバーにない、のどれが理由かを伝えます。

## サーバー全体でプッシュをオフにする

Expo、プッシュリレー、ブラウザーのプッシュサービスを通じてネットワークの外に何も出してはならない場合は、マスター管理者が **Admin Dashboard > 設定 > プッシュ通知** でプッシュをオフにできます。**Send push notifications** をオフにして確定します。

プッシュがオフの間:

- どのプロジェクトでも、スマートフォンやブラウザーには何もプッシュされません。[UnifiedPush](#unifiedpush-によるエアギャップ環境のプッシュ) で呼び出しを受け取るスマートフォンも同じです。
- デバイスを登録できません。各ユーザーの **ユーザー設定 > 通知方法** にある **プッシュ通知** タブにはプッシュがオフであることが表示され、「私への連絡方法」ではプッシュのデバイスを選べません。
- プッシュのルールによる呼び出しは送信されません。その人のオンコールログには `Push notification not sent: Push notifications are turned off on this server.` と記録されます。
- オンコールの準備状況ではプッシュのデバイスが使用できないものとして数えられ、フォールバックもそれらを飛ばします。確認済みの通知方法がプッシュのデバイスだけの人は、到達不能と表示されます。

引き続きスマートフォンで人に連絡するには、自社のアプリやゲートウェイ用の [カスタムチャネル](/docs/self-hosted/custom-notification-channels) を追加します。各 OneUptime サーバーは、変更から 10 秒以内にスイッチを読み直します。プッシュを再びオンにすると、デバイスはモバイルアプリの次回起動時に、またはブラウザーから再登録されます。 Enterprise Edition のカスタムチャネルは、エアギャップ環境でモバイルにプッシュを届けるために、HTTP の Webhook とネイティブの [MQTT ブローカー](/docs/self-hosted/custom-notification-channels#mqtt-ブローカーのトランスポート) の両方に対応しています。

## 重大なオンコールアラート (サイレントモードを上書き)

既定では、プッシュ通知は端末の設定に従います。サイレントのスマートフォンは鳴らず、おやすみモードは通知を保留します。オンコール担当者にとって午前 3 時にこれは誤った既定値なので、モバイルアプリにはデバイスごとの設定 **Settings > Notifications > Critical On-Call Alerts** があり、*オンコールの呼び出しだけ* がその両方を越えて音を鳴らせるようにします。

対象は意図的に狭くしています。対象になるのは、オンコールの通知ルールが生成した呼び出しだけです。オーナーの購読、メモ投稿のお知らせ、状態変更の更新、モニターの通知は、この設定がどうであっても決して昇格しません。

```mermaid title="オンコールの呼び出しがサイレントモードを越えて鳴るとき"
flowchart TB
    Page["オンコールの呼び出し"]
    Rule{"そのオンコールルールが<br/>「重大アラート」か？"}
    Device{"このデバイスで<br/>Critical On-Call<br/>Alerts がオンか？"}
    OS{"スマートフォンの<br/>システムが<br/>重大なアラートを<br/>許可しているか？"}
    Loud["サイレントモードと<br/>おやすみモードを<br/>越えて音を鳴らす"]
    Quiet["ほかのプッシュと同じく<br/>静かに配信"]
    Page --> Rule
    Rule -->|"はい"| Device
    Rule -->|"いいえ"| Quiet
    Device -->|"はい"| OS
    Device -->|"いいえ"| Quiet
    OS -->|"はい"| Loud
    OS -->|"いいえ"| Quiet
```

呼び出しがサイレントモードを上書きするには、次の 4 つがすべて満たされている必要があります。1 つでも欠けていれば、呼び出しは配信されますが、静かに届きます。

1. **担当者がそのデバイスでオンにしている。** デバイスごとに `UserPush.isCriticalAlertEnabled` に保存され、既定ではオフです。同じ人のスマートフォンとタブレットは別々に決めます。1.6.0 より新しいバージョンのアプリは、開くたびにこれを改めて報告し、スマートフォン自体の設定が重大なアラートを許可していない間はオフとして報告します。そのため、デバイスの一覧にはスマートフォンが実際にどう動くかが表示されます。
2. **呼び出しを送ったオンコールルールがそれを求めている。** **ユーザー設定 > 私への連絡方法** で、スマートフォンに通知するルールはそれぞれ、既定の「重大アラート」か、スマートフォンのサウンド設定に従う「通常」に設定されています。これにより、重大なインシデントでは担当者を起こし、軽微なものは静かに知らせることができます。ルールごとに `UserNotificationRule.pushNotificationLevel` に保存されます。
3. **サーバーが呼び出しを重大とマークする。** iOS には APNs の重大なサウンドのペイロードと `interruptionLevel: critical` を送り、Android には重大な通知チャンネルを指定します。`oncall_critical`、または選ばれたアラーム専用のチャンネルです ([アラーム音を選ぶ](#アラーム音を選ぶ) を参照)。
4. **オペレーティングシステムが許可している**。ここが 2 つのプラットフォームで異なる点です。

:::tabs
@tab iOS
iOS の重大なアラートには `com.apple.developer.usernotifications.critical-alerts` エンタイトルメントが必要です。Apple は、緊急の出来事を人に知らせるアプリに対して、申請に応じて開発者アカウントごとにこれを付与します。[Apple の Critical Alerts 申請フォーム](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/) から申請してください。

App Store の公式アプリ **OneUptime On-Call** は、**バージョン 1.5.0** からこのエンタイトルメントを持っています。それより前のバージョンは持っておらず、iOS が重大なアラートを提供することはないため、設定をオンにする前にアプリを更新してください。

アプリを自分でビルドする場合、エンタイトルメントは任意です。プロビジョニングプロファイルはチームに付与されていないエンタイトルメントを持てず、持てないエンタイトルメントを宣言したビルドは **署名に失敗します**。これをオンにしているのは `packages/MobileApp/eas.json` の `production` プロファイルだけで、Apple が公式アプリを公開するチームに付与しているためです。独自の Apple チームで署名するフォークは、Apple がそのチームにもエンタイトルメントを付与するまで、その `env` エントリーを削除する必要があります。付与されたら、ビルド時にオンにします。

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

または、`packages/MobileApp/eas.json` のビルドプロファイルの `env` ブロックに `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` を追加します。

デバイスでは、アプリの **Settings > Notifications > Critical On-Call Alerts** をオンにし、iOS に尋ねられたら重大なアラートを許可します。iOS の設定の **Settings > Notifications > OneUptime On-Call** にアプリ用の **Critical Alerts** スイッチが追加されるのは、アプリが許可を求めた後だけです。そのため、アプリで設定をオンにする前はこのスイッチはありません。確認を拒否した場合でも、後から iOS の設定のこのスイッチで重大なアラートを許可できます。

エンタイトルメントのないビルドでは、iOS は確認もスイッチも表示せず、アプリの設定画面には、このバージョンのアプリは重大なアラートを受け取れないと表示されます。iOS が表示していないスイッチを探しに行くよう担当者を促すことはありません。
@tab Android
Android にはベンダーの承認手続きはありませんが、おやすみモードの回避は、アプリ内の確認ではなくシステムの画面で利用者が許可します。担当者が設定をオンにすると、アプリが **Settings > Notifications > Do Not Disturb access** を開き、戻ってきたときに改めて確認します。

1.8.0 より新しいバージョンでは、アプリは重大な呼び出しを **アラーム** として、スマートフォンのアラームの音量で鳴らします。聞こえるかどうかは、スマートフォンをどう消音したかで変わります。

| スマートフォンの状態 | ほとんどの Android スマートフォン | Samsung のスマートフォン |
| --- | --- | --- |
| おやすみモード、またはそれをオンにするモード | 鳴る | 「サウンド」にしてあれば鳴る |
| 「バイブ」または「サイレント」 | 鳴る | 鳴らない |
| アラームも消音するおやすみモード | 鳴らないことがある | 鳴らないことがある |

- **Samsung**: 「バイブ」と「サイレント」では、スマートフォンは通知音を一切鳴らさないため、呼び出しも鳴りません。夜を静かに過ごすには、「サウンド」のままにして、「通知をミュート」か、睡眠用などのモードをオンにします。
- **おやすみモード** は、その中で誰かがオフにしていない限り、アラームを通します。オフにしてあっても、スマートフォンが「サウンド」で、そのモードが許可するアプリの一覧を独自に持っていなければ、上記のアクセスによって呼び出しは鳴ります。

アプリの設定画面には、スマートフォンの何かが呼び出しを無音にする場合に、その内容と対処方法が表示されます。バージョン 1.8.0 までは、重大な呼び出しはおやすみモードを通して鳴るだけで、「バイブ」と「サイレント」ではどのスマートフォンでも鳴りません。

このためにサーバーを更新する必要はありません。サーバーはこれまでどおり通知チャンネル `oncall_critical`、または選ばれたアラームのチャンネルを指定し、アプリがそれに対応するアラーム用チャンネルで呼び出しを鳴らします。Android はチャンネルを初めて作成したときにそのサウンドを固定するため、更新で新しいチャンネルが追加されます。古いチャンネルで担当者が選んでいた重要度、バイブレーション、サウンドは引き継がれます。
:::

動作を確認するには、**ユーザー設定 > 通知方法 > プッシュ通知** からデバイスにテスト通知を送ります。デバイスで重大なアラートが有効になっていれば、テストも重大なアラートとして送られます。先にスマートフォンを夜と同じように消音しておけば、本物の呼び出しが届くかどうかを耳で確かめられます。同じ一覧で、各デバイスの重大なアラートがオンかどうかと、オフのスマートフォンでオンにする方法を確認できます。

### アラーム音を選ぶ

重大な呼び出しは、担当者が別の音を選ばない限り、スマートフォン自身の重大なアラートの音を鳴らします。アプリの **Settings > Notifications > Alarm Sound** は Critical On-Call Alerts をオンにすると表示され、人を起こすために作られた、より大きな 5 つのアラームから選べます。Klaxon、Siren、Digital alarm、Smoke alarm、そして小さな音で始まりどんどん大きくなる Rising alarm です。どれも選ぶ前に再生して聞けます。選択はデバイスごとに `UserPush.criticalAlertSound` に保存され、テスト通知もその音で鳴ります。

- **iOS**: 呼び出しが音を指定し、iOS はその音をアプリから、サイレントモードを越えて、同じ画面で選んだ音量で鳴らします。音量は 25%、50%、75%、100% (既定) から選べ、`UserPush.criticalAlertVolume` に保存されます。
- **Android**: Android はチャンネルを作成したときにそのサウンドを固定するため、アラームごとに専用の通知チャンネルがあります。サーバーは選ばれたアラームのチャンネル (`oncall_critical_klaxon`、`oncall_critical_siren` など) を指定し、呼び出しはスマートフォンのアラームの音量で鳴ります。

デバイスは、選択できるバージョンのアプリが動くまでシステムの音のままです。そのため、古いアプリに、そのアプリにないアラームが送られることはありません。

Android の 1.8.0 より新しいバージョンでは、Alarm Sound の下の **Ring Until Answered** が、担当者が開くか消すまで、重大な呼び出しを最長 10 分間鳴らし続けます。担当者がオンにするまではオフで、選択はスマートフォンに保存され、サーバーはこれまでどおり呼び出しを送ります。iOS は呼び出しの音を一度だけ鳴らします。

### 確認されるまで呼び出しを繰り返す

プッシュのルールは、誰かが確認するまで呼び出しを再送できます。**ユーザー設定 > 私への連絡方法** で、プッシュのルールを追加するときに **確認されるまで繰り返す** を設定するか、後からルールの行で変更します。間隔は毎分、または 2、3、5、10、15、30 分ごとです。呼び出しはその間隔で最大 10 回まで再送され、インシデント、アラート、エピソードが確認された時点で止まります。再通知のように確認された後も続く呼び出しは、呼び出した相手の誰かが応答するか、インシデント、アラート、エピソードが解決されるまで繰り返されます。そうした呼び出しは [複数のポリシーが呼び出す場合](/docs/on-call/policies#複数のポリシーが呼び出す場合) に挙げています。ルールごとに `UserNotificationRule.repeatEveryMinutes` に保存され、既定の 0 では呼び出しは 1 回だけ送られます。

## トラブルシューティング

### プッシュ通知が届かない

- モバイルアプリが EAS Build でビルドされていることを確認します (Expo Go はプッシュ通知に対応していません)
- デバイスがデータベースの `UserPush` テーブルに登録されていることを確認します
- OneUptime サーバーのログで Expo Push API のエラーを確認します
- デバイスがインターネットに接続されていて、通知の許可が有効になっていることを確認します
- **ユーザー設定 > 通知方法 > プッシュ通知** を確認します。**通知を受信していません** と表示されたデバイスは受信を停止しており、再登録が必要です (下記参照)

### iOS の設定に Critical Alerts スイッチがない

- App Store から OneUptime On-Call を更新します。1.5.0 より前のバージョンは Apple の重大なアラートのエンタイトルメントなしでビルドされており、iOS はそれらに Critical Alerts スイッチをまったく表示しません
- アプリで **Settings > Notifications > Critical On-Call Alerts** をオンにします。iOS が自身の設定にスイッチを追加するのはアプリが許可を求めた後だけで、アプリはこの設定がオンになったときに許可を求めます
- オンコールの通知ルールやプッシュデバイスを削除して追加し直しても、これは変わりません。この設定はルールではなく、デバイス上のアプリに属します

### 重大なアラートがサイレントモードを上書きしない

- **その** デバイスでスイッチがオンになっているか確認します。設定はデバイスごとで、再インストールや一から設定した新しいスマートフォンでは新しいデバイス登録が作られます (古いスマートフォンのバックアップから設定したスマートフォンは、古いほうが通知を受け取らなくなった時点で、アプリの設定ごと古いスマートフォンの登録を引き継ぎます)
- その重大度のオンコールルールを **ユーザー設定 > 私への連絡方法** で確認します。「通常」に設定したプッシュのルールは、デバイスのスイッチに関係なく、スマートフォンのサウンド設定に従います
- **iOS**: ビルドが Apple の重大なアラートのエンタイトルメントを持っていること (上記参照) と、iOS Settings > Notifications > OneUptime On-Call で Critical Alerts が許可されていることを確認します
- **Android**: OneUptime On-Call を更新します。バージョン 1.8.0 までは、バイブやサイレントにしたスマートフォンでは、アプリの設定に関係なく重大な呼び出しが鳴りません
- **Samsung**: スマートフォンを「サウンド」のままにします。「バイブ」と「サイレント」では、アプリの設定に関係なく通知音が一切鳴りません。「通知をミュート」か、睡眠用などのモードなら、夜は静かなまま呼び出しは鳴ります
- **Android**: Settings > Notifications > Do Not Disturb access で、アプリにおやすみモードへのアクセスがあることと、おやすみモードやそれをオンにするすべてのモードでアラームが許可されていることを確認します
- **Android**: アラーム音を選んだ場合は、その音専用の通知チャンネルにもおやすみモードを上書きする許可が必要です。許可されていなければ、アプリの Alarm Sound 画面にそう表示されます
- 設定画面には、これらのうち何が欠けているかが表示されます。アプリが最後に要求した内容を信用するのではなく、OS から現在の状態を読み取ります。読み取った状態はサーバーにも伝えます

### 「未配信」と表示されたプッシュ

Expo がプッシュを受け付けても、デバイスに届いたとは限りません。Apple や Google がまだ拒否することがあります。OneUptime は各モバイルのプッシュの配信の受領確認を送信の約 15 分後に読み取ります。`EXPO_ACCESS_TOKEN` が設定されていない場合はプッシュリレーを経由します。受領確認がエラーを報告すると、プッシュのログと呼び出しのオンコールのタイムラインが、送信済みから **Push notification not delivered** に変わり、Expo のエラーコードが付きます。

- `DeviceNotRegistered`: モバイルアプリがデバイスから削除されたか、そのプッシュトークンが無効になりました。次のセクションを参照してください。
- `MessageRateExceeded`: 短時間にデバイスへ送られた通知が多すぎました。以後のプッシュは通常どおり送信されます。
- `MessageTooBig`: 通知がプッシュサービスの受け付ける大きさを超えていました。OneUptime は通知を収まるよう短くするため、通常は起こりません。起きた場合はご報告ください。
- `InvalidCredentials` または `MismatchSenderId`: プッシュを送った Expo プロジェクトのプッシュ認証情報が無効です。`EXPO_ACCESS_TOKEN` を使う場合は Expo プロジェクトのプッシュ認証情報を確認し、既定のリレーを使う場合は OneUptime のサポートに連絡してください。その後は、その種類のスマートフォンへのプッシュがすべて失敗するため、Admin Dashboard にもプッシュが失敗していると表示されます。

Expo がプッシュをその場で拒否した場合、プッシュのログにはすぐに理由が表示されます。プッシュリレー経由でも同じです。リレーはサーバーエラーで応答するのではなく、Expo のエラーコードをそのまま伝えます。

### ログに「DeviceNotRegistered」エラーが出る

Expo は、モバイルアプリがデバイスから削除されたとき、またはデバイスのプッシュトークンが無効になったときに `DeviceNotRegistered` を報告します。通常はプッシュの配信の受領確認でそう伝え、OneUptime はそれをプッシュの約 15 分後に読み取ります。プッシュがその場で拒否されることもあります。いずれの場合も、OneUptime はそのデバイスへの送信を停止します。デバイスは削除されるのではなく通知を受け取っていないとマークされるため、通知ルールは残り、届かなかった呼び出しのプッシュのログとオンコールのタイムラインに理由が表示されます。**ユーザー設定 > 通知方法 > プッシュ通知** には **通知を受信していません** と表示されます。所有者のほかのデバイスと通知方法には、引き続き呼び出しが届きます。

デバイスを復帰させるには、サインインした状態でそのデバイスのモバイルアプリを開きます。アプリが再登録され、Expo でプッシュトークンが更新され、デバイスはそのルールで再び通知を受け取ります。アプリが削除されていた場合は、再インストールしてサインインします。アプリが再登録される前に送られたプッシュの受領確認では、デバイスはマークされません。最新のモバイルアプリを古いスマートフォンのバックアップから新しいスマートフォンに設定すると、アプリは以前のプッシュトークンを OneUptime に伝えます。古いスマートフォンのデバイスがもう通知を受け取っていなければ、新しいスマートフォンがそのルールごと引き継ぎます。

プッシュリレー経由 (`EXPO_ACCESS_TOKEN` なし) でも同じように動作します。リレーはプッシュの送信時に `DeviceNotRegistered` を報告し、インスタンスが問い合わせた配信の受領確認を読み取ります。

どれも役に立たない場合は、OneUptime のログのエラーを添えて [hello@oneuptime.com](mailto:hello@oneuptime.com) までご連絡ください。

### Admin Dashboard にプッシュが失敗していると表示される

サーバー自身のプッシュ通知が送信されなくなると、Admin Dashboard にプッシュが失敗していると表示されます。プッシュリレー、Expo Push、Web Push のいずれかが拒否したか、接続できなかった場合です。Expo がプッシュを受け付け続けていても、配信レシートで Apple または Google がプッシュ認証情報を拒否したとわかった場合にも、そう表示されます。いつからか、どう応答されたか、または何をすべきかも表示されます。アンインストールされたアプリへのプッシュのように、1 台のデバイスだけが拒否したプッシュは数えません。プッシュが再び送信されると、動作中と表示されます。認証情報が拒否された後は、その種類のスマートフォン（iPhone または Android）へのプッシュが配信されたとレシートでわかったとき、つまり送信の約 15 分後に初めて動作中と表示されます。確認するにはテストプッシュを送ってください。

## UnifiedPush によるエアギャップ環境のプッシュ

ブラウザーの Web Push (VAPID) は、引き続きブラウザーベンダーのクラウドのプッシュサーバー (`fcm.googleapis.com`、`push.services.mozilla.com`、`web.push.apple.com`、`notify.windows.com`) を通じて配信されます。そのため、ブラウザーの Web Push はエアギャップにはなりません。

Google Play Services のない Android スマートフォンや、インターネットに出られないネットワーク上の Android スマートフォンは、代わりに [UnifiedPush](https://unifiedpush.org) で呼び出しを受け取れます。[ntfy](https://docs.ntfy.sh) などのプッシュアプリが Google のプッシュサービスの役割を担います。プッシュアプリは自分で運用するプッシュサーバーに接続し続け、OneUptime はそのサーバーに呼び出しを送ります。スマートフォンには 1.8.0 より新しいバージョンの OneUptime On-Call が必要です。

:::steps
1. OneUptime とスマートフォンの両方から届く場所で、セルフホストの `ntfy` などのプッシュサーバーを動かします。多くの呼び出しを一度に受け付けるように、その `visitor-request-limit-exempt-hosts` に OneUptime サーバーを指定します。
2. `ntfy` サーバーへのアクセスを制限している場合は、UnifiedPush に使うトピックへの書き込みを全員に許可します: `ntfy access '*' 'up*' write-only`。さらに、それを読めるユーザーをスマートフォン用に追加します: `ntfy user add phones` と `ntfy access phones 'up*' read-only`。
3. プッシュサーバーのアドレスがプライベートな場合は、OneUptime からの送信を許可します。Helm では `webhooks.allowPrivateNetwork: true`、Docker Compose では `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` です。証明書が自社の認証局によるものなら、`ssl.trustedCaBundle` または `TRUSTED_CA_CERTIFICATES_FILE` も設定します。
4. 各スマートフォンに `ntfy` アプリをインストールし、一度開きます。アプリの設定で自分のサーバーを既定のサーバーにし、アクセスを制限している場合はユーザーも追加します。このアプリのバッテリー最適化をオフにします。
5. OneUptime On-Call をインストールし、サインインして通知を許可します。Google のプッシュサービスがないスマートフォンでは、アプリが自動的にプッシュアプリに登録します。Google のプッシュサービスはあっても接続できないスマートフォンには、Google なしでビルドしたアプリが必要です: `EXPO_ANDROID_DEGOOGLED=true`、`packages/MobileApp/RELEASING.md` を参照してください。
6. アプリを閉じ、**ユーザー設定 > 通知方法 > プッシュ通知** の **テスト通知** でスマートフォンにテストを送ります。
:::

呼び出しは Google を経由したときと同じように表示されて鳴り、重大なアラートも、確認とエスカレーションのボタンも使えます。19.0.0 までの OneUptime サーバーは、ボタンのない通常の通知として送ります。再起動したスマートフォンには、一度ロックを解除するまで呼び出しが届きません。

呼び出しは届け先のスマートフォン向けに暗号化されるため (RFC 8291、`aes128gcm`)、プッシュサーバーもプッシュアプリも内容を読めません。OneUptime は VAPID キーを送らないので、VAPID キーを求めるプッシュサーバーは使えません。

プッシュサーバーが HTTP `404` または `410` を返すと、OneUptime はそのデバイスを通知を受信していないものとして記録し、オンコールのルールは残します。プッシュアプリが削除されたり、スマートフォンの登録を終了したりすると、呼び出しが届かなくなったことと、何をすればよいかを知らせる通知がスマートフォンに表示されます。

クロスプラットフォームのモバイルランタイムを一切認めない環境では、MQTT を使う Enterprise Edition の [カスタム通知チャネル](/docs/self-hosted/custom-notification-channels#mqtt-ブローカーのトランスポート) を、Kotlin だけで書かれた [Android MQTT On-Call Companion テンプレート](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) と組み合わせるか、社内の [SMS・通話ゲートウェイ](/docs/self-hosted/sms-and-call-gateway) を使ってください。

## 次のステップ

:::cards
- [モバイルアプリ](/docs/mobile-desktop-apps/index): OneUptime On-Call アプリをインストールしてサインインします。
- [モバイルアプリのトラブルシューティング](/docs/mobile-desktop-apps/faq-troubleshooting): スマートフォンでのサインインと通知の問題を解決します。
- [エスカレーションルール](/docs/on-call/escalation-rules): 誰をいつ呼び出すかを決めます。
- [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access): サーバーが自分のネットワーク内で到達できる範囲。
- [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics): Apple と Google が受け取ったプッシュと拒否したプッシュを数えます。
:::
