# サプライチェーンセキュリティ

インストールするものを、動かす前に確認します: OneUptime の各リリースは、イメージと Helm チャートに署名し、各イメージの中身と、そこにある既知の脆弱性を公開しています。エアギャップ環境のネットワークに何かを持ち込む前に、インターネットに到達できるマシンで確認してください。

:::cards
- [イメージの署名](#イメージの署名を検証する): OneUptime のリリースワークフローに結び付いた、Sigstore cosign。
- [チャートの署名](#チャートの署名を検証する): `helm verify` で確認する、OneUptime の鍵。
- [SBOM と来歴](#イメージの-sbom-と来歴を読む): 各イメージの中身と、そのビルド方法。
- [脆弱性レポート](#脆弱性レポート): 出荷された日に、各イメージで知られていたもの。
:::

## 各リリースが公開するもの

| 何か | どこにあるか | 確認方法 |
| --- | --- | --- |
| Docker Hub と GitHub Container Registry にある、Community Edition と Enterprise Edition のすべてのイメージの署名 | レジストリの各イメージの隣 | `cosign verify` |
| OneUptime の鍵で署名された Helm チャート | `.prov` ファイルを含むチャートリポジトリ | `helm verify` |
| 各イメージの SPDX の SBOM と SLSA の来歴の構成証明 | レジストリにある、各イメージのマニフェストの中 | `docker buildx imagetools inspect` |
| 各イメージとアーキテクチャの CycloneDX の SBOM | [GitHub](https://github.com/OneUptime/oneuptime/releases) のリリース | 読むか、Dependency-Track などのツールに読み込む |
| それらの各 SBOM に対する Grype の脆弱性レポートと、重大度別のまとめ | GitHub のリリース | 読む |

## イメージの署名を検証する

各イメージは [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) で、キーレスで署名されています: 署名証明書は GitHub が保証する OneUptime のリリースワークフローを示し、署名は Sigstore の公開透明性ログに記録されます。ダウンロードする鍵はありません。

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

検証済みの署名を表示して `0` で終了します。ほかのイメージや、署名後に変更されたイメージは失敗します。同じコマンドで、`ghcr.io/oneuptime/app`、Enterprise Edition の `enterprise-14.0.102` タグ、その他すべてのイメージを確認できます。マルチプラットフォームのインデックスだけでなく各プラットフォームのイメージも署名されているため、`air-gap.sh save` が保存するように一つのプラットフォーム向けに保存したイメージも、そのダイジェストで検証できます。

## チャートの署名を検証する

各リリースは、OneUptime の鍵でチャートに署名します。その鍵のフィンガープリントは `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697` です。

:::steps
### 鍵をインポートする

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

`gpg --list-keys` が上記のフィンガープリントを表示することを確認します。

### チャートを検証する

`air-gap.sh save` は、チャートとその `.prov` ファイルを、バンドルの `chart` フォルダーに並べて保存します:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

署名鍵とチャートのハッシュを表示し、チャートが変更されていれば失敗します。
:::

## イメージの SBOM と来歴を読む

各イメージには、ビルド時に書き込まれた SPDX の SBOM と SLSA の来歴の構成証明が含まれています:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

GitHub の各リリースには、各イメージとアーキテクチャの CycloneDX の SBOM も `app-14.0.102-linux-amd64.cdx.json` のような名前で添付されているため、レジストリに接続しなくてもイメージの中身を読めます。

## 脆弱性レポート

GitHub の各リリースには、各 CycloneDX の SBOM に対する Grype のレポートが `app-14.0.102-linux-amd64.grype.json` のような名前で添付され、各イメージの検出結果を重大度別に数える `vulnerability-summary.md` も添付されています。これらは、リリースが出荷された日に知られていたことを示します。今日知られていることを確認するには、同じ SBOM を自分のスキャナーでもう一度スキャンします。例:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

セキュリティ修正は新しいリリースで提供されます。OneUptime はアドバイザリを [GitHub](https://github.com/OneUptime/oneuptime/security/advisories) で公開しており、動かしているバージョンに影響するものがあると、[アップデートの確認](/docs/self-hosted/update-checks) がマスター管理者に知らせます。

`oneuptime/browser-runner` イメージをスキャンすると、新しい Firefox や Chromium で修正される脆弱性も表示されることがあります。[合成モニター](/docs/monitor/synthetic-monitor) はこれらのブラウザーで動き、ブラウザーは Playwright に付属しています。OneUptime が新しいブラウザーを出荷できるのは Playwright がそれを備えてからで、Mozilla や Google の公開から数週間後になることがよくあり、その後の次のリリースで出荷します。ブラウザーが開くのは、あなた自身の合成モニターがアクセスするものだけです。Kubernetes では、合成モニターのないプローブはこのイメージなしで動かせます。Helm の values で `probes.<name>.browserRunner.enabled` を `false` に設定します。

## 持ち込んだ後にバンドルを確認する

`air-gap.sh push` は、何かをプッシュする前にバンドルのすべてのファイルを `SHA256SUMS` と照合するため、持ち込む途中で変わったファイルは検出されます。手動で確認するには:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## 次のステップ

:::cards
- [エアギャップ環境へのインストール](/docs/installation/air-gapped): インターネットのないネットワークに、リリースを持ち込みます。
- [ハードニングガイド](/docs/self-hosted/hardening): 規制のあるネットワーク向けに、インストールを堅牢化します。
- [NIST SP 800-53 の管理策マッピング](/docs/self-hosted/nist-800-53): OneUptime が対応するものと、自分の責任として残るもの。
:::
