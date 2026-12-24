# ネットワークベンダー別ガイド (Sophos、Extreme、Cambium)

OneUptime で 3 つの一般的な環境を最初から最後まで監視する方法です。IPsec トンネル、WAN リンク、SD-WAN を持つ Sophos Firewall(XGS、SFOS)、ファブリックを持つ Extreme Networks のスイッチ(EXOS / Switch Engine と Fabric Engine / VOSS)、そして各無線のチャネルと送信出力まで含めた Cambium Networks の cnMatrix スイッチとエンタープライズ Wi-Fi アクセスポイントです。SAN スイッチ（Brocade Fabric OS と Cisco MDS 9000）も、各 Fibre Channel ポートのエラーまで扱います。

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): トンネル、WAN リンク、ゲートウェイ、SD-WAN。
- [Extreme Networks](#extreme-networks-exos-switch-engine-と-fabric-engine-voss): スイッチ、ファブリック、そのハードウェア。
- [Cambium Networks](#cambium-networks-エンタープライズ-wi-fi-と-cnmatrix): 各無線までのアクセスポイントと、cnMatrix スイッチ。
- [Brocade Fabric OS](#brocade-fabric-os): Fibre Channel ポート、光モジュール、センサー、ファブリックのイベント。
- [Cisco MDS 9000](#cisco-mds-9000): Fibre Channel インターフェース、VSAN、スロードレイン、ポートモニターのアラーム。
:::

## 仕組み

どのガイドも同じ部品を使います。

```mermaid title="各ベンダーガイドが使う部品"
flowchart TB
    Device["ファイアウォール、スイッチ、<br/>アクセスポイント"]
    Probe["プローブ"]
    Snmp["ベンダーテンプレート:<br/>ヘルス OID と SNMP テーブル"]
    Syslog["syslog: ログパイプライン、<br/>ログ モニター、記録ルール"]
    Monitor["推奨アラート付きの<br/>ネットワークデバイス モニター"]
    Incident["インシデントとアラート"]
    Device -->|"SNMP"| Probe
    Device -->|"syslog とトラップ"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- 機器ごとに 1 つの [ネットワークデバイス](/docs/monitor/network-device-monitor)。到達できるプローブがポーリングし、適切なヘルス OID と [SNMP テーブル](/docs/monitor/network-device-monitor#snmp-テーブル) を持ち込むベンダーテンプレートを使います。
- アラート用に、デバイスごとに 1 つのネットワークデバイス モニター。デバイスのページから作成すると、[推奨アラート](/docs/monitor/network-device-monitor#推奨アラートパック)(正常な状態を知っている各テーブルの行ごとのアラートを含む)が自動で入ります。フリートでは、[アラートポリシー](/docs/monitor/network-device-monitor#アラートポリシー) がすべてのデバイスにモニターを維持します。
- ベンダーがログでしか報告しないものには、プローブへの syslog（OneUptime が自動的に [ネットワークイベント](/docs/monitor/network-events) として読み取ります）、トンネルやゲートウェイごとに 1 回アラートを出す [Group By 付きのログ モニター](/docs/monitor/logs-monitor#グループごとのアラートgroup-by)、そしてそのログの数値をグラフ化する [ログの記録ルール](/docs/telemetry/log-recording-rules) を使います。

## Sophos Firewall (XGS / SFOS)

| 見たいもの | 取得元 |
| --- | --- |
| ファイアウォールのヘルス: メモリ、ディスク、スワップ、HA の状態、IPsec サービス、コアごとの CPU | ベンダーテンプレート **Sophos Firewall (SFOS / XGS)** を使った SNMP |
| 名前で示す各 IPsec トンネルのステータス | SNMP テーブル `ipsec_tunnels`(SFOS v20 以降) |
| 各 WAN リンクのステータス、スループット、使用率、エラー | WAN ポートのインターフェースのウォーク |
| 各 WAN リンクのレイテンシ、パケットロス、ジッター | OneUptime のプローブからの Ping モニターとデバイスのポーリング |
| ゲートウェイのアップとダウン、SD-WAN の SLA の達成可否、SD-WAN の経路の変更 | ファイアウォールの syslog |
| ゲートウェイごとの SD-WAN のレイテンシ、ジッター、パケットロスのグラフ | SD-WAN の SLA ログに対するログの記録ルール |

Sophos は、どの SFOS のバージョンでも、ゲートウェイや SD-WAN のヘルスを SNMP で報告しません。それはファイアウォールのログと Sophos Central のアラートにしかないため、最後の 3 行は syslog を経由します。

### ファイアウォールを登録する

:::steps
1. ファイアウォールで、**Administration → SNMP** から SNMP を有効にします。SNMPv3 ユーザーまたは v2c のコミュニティを追加し、プローブのアドレスからの問い合わせを許可します。
2. OneUptime で **ネットワーク → デバイス** に移動し、**デバイスを追加** をクリックします。ファイアウォールの管理アドレスを入力し、到達できるプローブを選んで、**SNMP** で SNMP 認証情報を追加します。
3. デバイスの **設定** ページの **ポーリングとデータ収集** で、**ベンダーのヘルステンプレート** からテンプレート **Sophos Firewall (SFOS / XGS)** を適用し、**Add a Vendor's Tables** からそのテーブルを追加します。または **ベンダーのヘルステンプレートを自動適用** をオンにすると、最初のポーリングで両方が行われます。
:::

次のポーリングの後、デバイスの **SNMP テーブル** ページには、各 IPsec 接続がそのステータス(active、inactive、partially active)とともに、CPU コアとあわせて一覧表示されます。SFOS はコアに 196608 から番号を振るため、CPU は単一の `hrProcessorLoad.1` ではなくテーブルから取得します。

### すべての IPsec トンネルにアラートを出す

デバイスのページで **モニターを作成** をクリックします。推奨アラートには **IPsec Tunnels: row unhealthy** が含まれます。これは `ipsec_tunnels` テーブルに対する Row `*` の **SNMP テーブル行の異常** 条件で、アクティブでないトンネルごとにトンネル名のインシデントを 1 つ作成し、トンネルが戻るとそれぞれを解決します。

Sophos がアクティブと報告するトンネルは、セキュリティアソシエーションが確立しているだけです。トラフィックが通ることを確かめるには、一方のサイトのプローブから各トンネルの向こう側のホストへの [Ping モニター](/docs/monitor/ping-monitor) を追加し、**ネットワーク → トポロジー → サイトのリンク** で 2 つの [サイト](/docs/monitor/network-sites) の間にトンネルをサイトのリンクとして描いて、そのモニターに紐付けます。マップ上のリンクはそのモニターの色になります。

### WAN リンク

- **ポートのヘルス。** インターフェースのウォークは、すでに各 WAN ポートのステータス、送受信ビット、使用率、エラーを測定しています。ファイアウォールのモニターで、**インターフェース** を WAN ポートの名前(すべてのポートなら `*`)にした **SNMP インターフェースのダウン** または **SNMP インターフェースの使用率（%）** の条件が、リンクごとにアラートを出します。
- **経路の品質。** 各リンクのレイテンシ、パケットロス、ジッターはファイアウォールの外から測定します。OneUptime のクラウドプローブから各 WAN リンクのパブリックアドレスへの Ping モニターと、サイトのプローブから各 ISP のゲートウェイへの Ping モニターです。それらのモニターのパケットロスとジッターの条件がリンクごとにアラートを出し、**ネットワーク → トポロジー → レイテンシマトリクス** は、すべてのプローブとすべてのモニターの組み合わせをひと目で示します。
- **トラフィック。** SFOS は NetFlow v5 をエクスポートします。プローブのフローコレクターが既定で待ち受ける UDP 2055 でプローブに送ると、デバイスの **トラフィック** ページに、各 WAN リンクで誰が誰と通信しているかが表示されます。詳しくは [ネットワークトラフィック](/docs/monitor/network-traffic) を参照してください。

### syslog からのゲートウェイと SD-WAN

:::steps
1. プローブの syslog レシーバーは既定で有効です。ポート 5140 を UDP と TCP で待ち受けます(`PROBE_SYSLOG_RECEIVER_PORT` で変更できます)。プローブが Docker で動いている場合はポートを公開します。メッセージは、ホスト名または **その他のアドレス** のいずれかが送信元のアドレスであるネットワークデバイスに照合され、デバイスの **イベント** ページと **ログ** ページに表示されます。
2. ファイアウォールの **System services → Log settings** で、プローブとそのポートを指す syslog サーバーを追加し、IPsec とゲートウェイの **Event** ログタイプと、**SD-WAN** ログタイプにチェックを入れます。SLA のログは、これにチェックを入れるまでオフのままです。
3. 解析する必要はありません。OneUptime はファイアウォールの `key=value` フィールドを `sophos.*` 属性として読み取り、そこからトンネル、ゲートウェイ、SD-WAN の SLA の変化、フェイルオーバー、サインインを [ネットワークイベント](/docs/monitor/network-events) として読み取ります。デバイスの **ログ** ページでログを開くと、使っている SFOS のバージョンが生成する正確な属性名を確認できます。
4. デバイスの **イベント** ページで **アラートを作成** をクリックし、アラートを選びます。入力済みの [ログ モニター](/docs/monitor/logs-monitor) が開きます。各トンネルやゲートウェイが個別にアラートを出すように **グループ化する属性** が、ファイアウォールが復旧を報告したときに各アラートが閉じるように **解決する属性** が設定されています。下の行が、最初に作る 3 つです。
5. SD-WAN の品質をグラフ化します。SD-WAN のログ記録がオンになっていると、ファイアウォールはプロファイルとゲートウェイごとに SLA の要約(`latency`、`jitter`、`packet_loss`)を書き出します。**ログ → 設定 → 記録ルール** で、`sophos.gw_name` と `sophos.profile_name` でグループ化した `sophos.latency` の平均など、数値ごとに 1 つのルールを作成し、結果をグラフ化するか、ゲートウェイでグループ化する [メトリクスモニター](/docs/monitor/metrics-monitor) でアラートを出します。[ログの記録ルール](/docs/telemetry/log-recording-rules) でこの例を説明しています。
:::

| アラート | 数えるイベント | アラートの単位 | 閉じるイベント |
| --- | --- | --- | --- |
| VPN トンネルがダウンしたとき | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| WAN リンクがダウンしたとき | `gateway.down` | `network.gateway.name` | `gateway.up` |
| SD-WAN リンクが SLA を下回る | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

最初の 2 つは **アラートを作成** の一覧にあります。3 つ目は、そのイベントの 1 つを開いて **このイベントのアラートを作成** をクリックします。syslog のイベントは SNMP テーブルを補います。トンネルが落ちた瞬間に届く一方、テーブルは一度も上がらなかったトンネルも捉えます。

### トラップ

Sophos の通知はすべて同じトラップ `sfosNotification`(`1.3.6.1.4.1.2604.5.1.8.1.1`)で、イベントは `sfosTrapMessage`(`1.3.6.1.4.1.2604.5.1.8.1.2`)にテキストとして入っています。1 種類のイベントにアラートを出すには、**SNMP トラップの受信（トラップ OID）** の 等しい `1.3.6.1.4.1.2604.5.1.8.1.1` と、その varbind に対する **SNMP トラップの Varbind 値**(たとえば 含む `IPSec`)を組み合わせます。ファイアウォールのトラップの送信先は、SNMP v2c か、OneUptime がファイアウォールのポーリングに使うユーザーの SNMPv3 に設定してください。プローブのトラップレシーバーは v1、v2c、v3 のトラップを受け取ります。

## Extreme Networks (EXOS / Switch Engine と Fabric Engine / VOSS)

| 見たいもの | 取得元 |
| --- | --- |
| EXOS: CPU、温度とそのアラーム、電源の状態、電源装置、ファン、スロットごとのメモリ、スタックメンバー | テンプレート **Extreme Networks EXOS / Switch Engine** |
| Fabric Engine: スロットごとの CPU とメモリ、温度センサー、ファン、電源装置、vIST セッション、I-SID 数 | テンプレート **Extreme Networks Fabric Engine / VOSS** |
| ネイバー名で示す各 Fabric Connect(IS-IS)の隣接関係 | Fabric Engine テンプレートのテーブル `isis_adjacencies` |
| ポート、LLDP のネイバー、ネットワークマップ | 両方ともインターフェースのウォーク |

### どのテンプレートか

Extreme の汎用ハードウェア(5000 シリーズと 7000 シリーズ)上の Fabric Engine は、EXOS と同じエンタープライズ番号を報告します。どの OS が動いているかを示すのは、システムの説明(`7520-48Y-8C-FabricEngine (9.0.4.0)`)だけです。OneUptime は両方を読むため、自動適用とデバイスのページの提案は正しいテンプレートを選び、古い VSP スイッチは Avaya/Nortel のツリーを報告して、直接 Fabric Engine として認識されます。

### ファブリックとハードウェアのアラート

Fabric Engine スイッチの推奨アラートには **Fabric Adjacencies (IS-IS): row unhealthy** が含まれ、隣接関係がアップしていないネイバーごとにインシデントを 1 つ作成します。Fabric Engine は隣接関係が変わったときにトラップ `rcnIsisPlsbAdjStateTrap`(`1.3.6.1.4.1.2272.1.21.0.281`)も送り、これに対する **SNMP トラップの受信（トラップ OID）** の条件は、次のポーリングを待たずに数秒でアラートを出します。

電源装置、ファン、温度センサー、スタックメンバーは正常な値を宣言するテーブルなので、推奨アラートでそれぞれ行ごとのアラートが付きます。

### フローと Wi-Fi

EXOS と Fabric Engine は、フローを sFlow と IPFIX としてエクスポートします。sFlow を UDP 6343 で、または IPFIX を UDP 4739 でプローブに送ると、デバイスの **トラフィック** ページにトラフィックが表示されます。[ネットワークトラフィック](/docs/monitor/network-traffic) を参照してください。

IQ Engine(HiveOS)のアクセスポイントと ExtremeCloud IQ Controller には独自のベンダーテンプレートがあり、デバイスの **Wi-Fi** ページを埋めます。これらについては、Ubiquiti UniFi、HPE Aruba、TP-Link Omada、Juniper Mist とともに [対応している Wi-Fi ベンダー](/docs/monitor/network-device-monitor#対応している-wi-fi-ベンダー) で説明しています。

## Cambium Networks (エンタープライズ Wi-Fi と cnMatrix)

### アクセスポイント

:::steps
1. アクセスポイントで SNMP を有効にします。cnMaestro では、SNMP は AP グループごとに設定します: **Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**。v2c の読み取りコミュニティまたは SNMPv3 ユーザーで有効にします。
2. 各アクセスポイントを管理アドレスとその認証情報で追加し、テンプレート **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)** を適用するか、自動適用をオンにします。
3. デバイスの **Wi-Fi** ページを開きます。オンになっている無線の数、クライアント、SSID を示し、続いて各無線のバンド、チャネル、周波数、チャネル幅、送信出力、クライアント、ノイズフロア、エアタイムと、各 SSID とそのクライアントを表示します。周波数はバンドとチャネルから算出され、アクセスポイント自体は報告しません。
:::

役に立つアラートで、どれも `wifi_radios` テーブルに対する Row `*` の条件なので、各無線が個別にアラートを出します。

| アラート | 条件 |
| --- | --- |
| 無線がオフになった | **SNMP テーブル行の異常**、推奨アラートの一部 |
| 送信出力が変わった | **SNMP テーブルの値**、列 TX Power、計画した出力と等しくない |
| 混雑した無線 | **SNMP テーブルの値**、列 Clients、上限より大きい |
| ノイズの多いチャネル | **SNMP テーブルの値**、列 Noise Floor、`-80` より大きい |

無線の数値はすべてメトリクス(`oneuptime.monitor.snmp.table.value`、無線と列ごとに 1 系列)でもあるため、チャネル、出力、クライアントを時系列でダッシュボードにグラフ化できます。チャネルが変わり続けるのは DFS が働いているためです。

Cambium がクライアントの総数を報告するのはファームウェア 6.5.3 からで、それより前のファームウェアは 0 を返します。

### cnMatrix スイッチ

テンプレート **Cambium Networks cnMatrix** は CPU、RAM、フラッシュ、温度、電源電圧を収集し、テーブルとしてファン、冗長電源、各ポートの PoE 消費を収集します。ポートと LLDP のネイバーは、ほかのスイッチと同じくインターフェースのウォークから得られます。

### cnMaestro のアラーム

cnMaestro は、アクセスポイントのオフラインなどのアラームを HTTPS の Webhook に送れます。それを [受信リクエストモニター](/docs/monitor/incoming-request-monitor) に向けると、それらのアラームが SNMP のデータと並ぶ OneUptime のインシデントになります。

## Brocade Fabric OS

| 見たいもの | 取得元 |
| --- | --- |
| スイッチの状態、ファームウェア、CPU、メモリ | SNMP と、ベンダーテンプレート **Brocade Fabric OS (SAN switches)** |
| スイッチのステータス、センサー、交換可能ユニット（FRU）を行ごとに | テンプレートのテーブル `switch_status`、`sensors`、`frus` |
| 各 Fibre Channel ポートの種類、ダウンしたポートがダウンしている理由、毎秒のエラー、破棄されたフレーム、クレジット待ち | SW-MIB と FCMGMT-MIB、デバイスの **インターフェース** ページ |
| 各光モジュールの受信・送信パワー、温度、電圧、バイアス電流 | FA-EXT-MIB、**トランシーバー** カード |
| スイッチ間リンクのダウン、ファブリックの分断や再構成、ゾーニングの変更、MAPS のアラート、FRU の変更 | SNMPv3 トラップ |

Fabric OS のスイッチとディレクターはすべて `1.3.6.1.4.1.1588.2.1.1` 配下のシステムオブジェクト ID を報告するので、テンプレートはそのすべてに適用され、Brocade のほかの製品には適用されません。VDX と SLX のスイッチは今のテンプレートのままです。

### Fabric OS で SNMP を設定する

:::steps
1. 認証と暗号化（SHA と AES）を使う SNMPv3 ユーザーを追加します。`snmpconfig --set snmpv3` がユーザー、プロトコル、パスフレーズを尋ねます。
2. `snmpconfig --set mibCapability` で FA-MIB を有効にします。各ポートの 64 ビットのエラーカウンターと光モジュールはここにあります。無効だと、ポートは CRC エラー、符号化エラー、クラス 3 の破棄フレーム、クレジット待ちだけを 32 ビットのカウンターで報告します。
3. OneUptime で、管理アドレスとそのユーザーでスイッチを追加します。**ベンダーのヘルステンプレートを自動適用** がオンなら最初のポーリングでテンプレート **Brocade Fabric OS (SAN switches)** が適用されます。オフなら、デバイスの **設定** ページの **ベンダーのヘルステンプレート** から適用します。
:::

これでデバイスの **インターフェース** ページは、各 Fibre Channel ポートに E-Port や F-Port などの種類を付け、ダウンしたポートの理由を `switchshow` と同じ言葉（No light、No module、Disabled）で示します。**Fibre Channel ポート** カードは、各ポートのエラー、破棄されたフレーム、クレジットのカウンターを 1 秒あたりでグラフにします。

ポートの CRC エラー、無効な伝送ワード、リンク障害、同期と信号の喪失がそのポートのエラーです。**SNMP インターフェースのエラー（1 秒あたり）** がそれでアラートを出し、推奨アラートには 10 秒に 1 回を超えるエラーで発生する **Fibre Channel port errors** が含まれます。破棄されたフレームとクレジット待ちはエラーではありません。そのどれかでアラートを出すには **SNMP Fibre Channel カウンター（1 秒あたり）** を使います。

### Virtual Fabrics

Virtual Fabrics を使うシャーシは、論理スイッチごとに独自の SNMPv3 コンテキスト（`VF:` と論理スイッチのファブリック ID）で応答します。論理スイッチごとに 1 台のデバイスを、すべてシャーシの管理アドレスで追加し、それぞれに **SNMP v3 のコンテキスト**（`VF:128`、`VF:20`）を設定します。コンテキストのないデバイスは既定の論理スイッチを読み取ります。

### Brocade のトラップ

Fabric OS はトラップを SNMPv3 で送ります。`snmpconfig --set snmpv3` で、OneUptime がポーリングに使うユーザーのトラップの宛先として、UDP ポート 162 のプローブを追加します。プローブは、ポーリングするデバイスのユーザーの SNMPv3 トラップを受け付けます（[SNMPv3 のトラップと inform](/docs/monitor/network-device-monitor#snmpv3-のトラップと-inform) を参照）。各論理スイッチのトラップはそのコンテキストを名乗るので、その論理スイッチのデバイスでだけ発生します。Fabric OS のアップグレードで個々のトラップがまたオフになることがあります。アップグレード後に `snmpconfig --show mibCapability` で確認し、`snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn` でオンに戻します。

Brocade スイッチの推奨アラートには、重要なファブリックのイベントごとに 1 つずつ含まれます。**Inter-switch link down**（E-Port のオフライン）、**Fabric segmented**、**Fabric reconfigured**、**Zone configuration changed**、**MAPS alert**、**Field-replaceable unit changed** です。

## Cisco MDS 9000

| 見たいもの | 取得元 |
| --- | --- |
| CPU とメモリ | SNMP と、ベンダーテンプレート **Cisco MDS 9000 (SAN switches)** |
| 電源、モジュール、ファントレイを行ごとに | テンプレートのテーブル `power_supplies`、`modules`、`fan_trays` |
| すべての VSAN とその状態 | テンプレートのテーブル `vsans` |
| 各 fc インターフェースの種類、ダウンしたインターフェースがダウンしている理由、毎秒のエラー、破棄されたフレーム、クレジットロス、クレジット待ち | CISCO-FC-FE-MIB、デバイスの **インターフェース** ページ |
| 各光モジュールの測定値とアラームのしきい値 | CISCO-ENTITY-SENSOR-MIB、**トランシーバー** カード |
| ポートモニターのアラーム、リンクのダウン、ゾーン、VSAN、ファブリック、FRU の変更 | トラップ |

MDS は Cisco のエンタープライズ番号をほかのすべての Cisco デバイスと共有するため、OneUptime はモデル、または `Cisco NX-OS(tm) m9` で始まるシステムの説明で MDS を見分けます。IOS、IOS-XE、Nexus のスイッチは今の Cisco テンプレートのままです。

### NX-OS で SNMP を設定する

:::steps
1. 読み取り専用の SNMPv3 ユーザーを追加します: `snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`。`network-operator` ロールは読み取るだけで、何も変更できません。
2. そのユーザーでトラップをプローブに送ります: `snmp-server host <probe-address> traps version 3 priv oneuptime`。
3. 既定でオフのトラップをオンにします: `snmp-server enable traps zone`、`snmp-server enable traps vsan`、`snmp-server enable traps fcdomain`、`snmp-server enable traps fspf`、そして光モジュール用に `snmp-server enable traps link cisco-xcvr-mon-status-chg`。
4. OneUptime で、管理アドレスとそのユーザーでスイッチを追加します。テンプレート **Cisco MDS 9000 (SAN switches)** は同じように適用されます。
:::

MDS の推奨アラートには、インターフェースごとに 1 回の **Credit loss (slow drain)** と **Timeout discards (slow drain)** が含まれます。バッファークレジットを返さなくなったホストやアレイは、その後ろのすべてのフローを遅くし、これらのカウンターが最初にそれを示します。

### ポートモニターのアラーム

MDS のポートモニターのポリシーは、ポートのカウンターがしきい値を超えると RMON アラームを発生させます。推奨アラートには **Port monitor alarm** が含まれ、そのアラートは "Port monitor: Credit loss rising on fc1/5" のようにカウンターとインターフェースを名指しします。スロードレインを監視するポリシーの例です:

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## トラブルシューティング

:::details IPsec Tunnels テーブルにステータスがない
トンネルのステータスには SFOS v20 以降が必要です。認証情報の SNMP ビューに Sophos のエンタープライズツリー(`1.3.6.1.4.1.2604`)が含まれていることも確認してください。制限された v3 ユーザーは、多くの場合システムグループと IF-MIB しか見えません。
:::

:::details ファイアウォールから syslog が届かない
プローブは、`PROBE_SYSLOG_RECEIVER_ENABLED=false` で起動していない限り、ポート 5140 で UDP と TCP の syslog を待ち受けます。プローブが Docker で動いている場合は、そのポート、または設定した `PROBE_SYSLOG_RECEIVER_PORT` を公開してください。メッセージは送信元のアドレスでデバイスに照合されるため、OneUptime でのファイアウォールのホスト名、または **その他のアドレス** のいずれかが、syslog を送るアドレスである必要があります。そうなるまでは、ネットワークの **イベント** ページに **まだデバイスではありません** として表示されます。
:::

:::details Fabric Engine スイッチに EXOS のテンプレートが適用された
テンプレートはスイッチのシステムの説明から選ばれます。デバイスの概要に Fabric Engine を示す説明(`7520-48Y-8C-FabricEngine (9.0.4.0)` など)が表示されているか確認してください。表示されている場合は、EXOS の OID とテーブルを削除し、**ベンダーのヘルステンプレート** から **Extreme Networks Fabric Engine / VOSS** を適用します。
:::

:::details Cambium のアクセスポイントがクライアント 0 と報告する
クライアントの総数にはファームウェア 6.5.3 以降が必要です。古いファームウェアでも、無線はチャネル、出力、ノイズフロアを報告します。
:::

## 次のステップ

:::cards
- [ネットワークデバイス モニター](/docs/monitor/network-device-monitor): デバイスが収集するすべてのものと、アラートに使えるすべての条件。
- [ネットワークイベント](/docs/monitor/network-events): 各ベンダーの syslog が伝える内容を、イベントとアラートとして。
- [ログパイプライン](/docs/telemetry/log-pipelines): ファイアウォールのログを属性に分解します。
- [ログ モニター](/docs/monitor/logs-monitor): トンネルやゲートウェイごとに 1 回アラートを出します。
:::
