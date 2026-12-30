# 供应链安全

在你安装的内容运行之前检查它：OneUptime 的每个版本都会为它的镜像和 Helm chart 签名，并公布每个镜像包含的内容以及其中已知的漏洞。请在能访问互联网的机器上检查它们，然后再把任何东西带进离线隔离网络。

:::cards
- [镜像签名](#验证镜像的签名): Sigstore cosign，与 OneUptime 的发布工作流绑定。
- [Chart 签名](#验证-chart-的签名): OneUptime 的密钥，用 `helm verify` 检查。
- [SBOM 和来源证明](#读取镜像的-sbom-和来源证明): 每个镜像包含什么，以及它是如何构建的。
- [漏洞报告](#漏洞报告): 每个镜像在发布当天已知的漏洞。
:::

## 每个版本发布的内容

| 内容 | 位置 | 如何检查 |
| --- | --- | --- |
| Docker Hub 和 GitHub Container Registry 上每个镜像（社区版和企业版）的签名 | 在镜像仓库中每个镜像的旁边 | `cosign verify` |
| 用 OneUptime 的密钥签名的 Helm chart | chart 仓库中，与它的 `.prov` 文件放在一起 | `helm verify` |
| 每个镜像上的 SPDX SBOM 和 SLSA 来源证明 | 镜像仓库中每个镜像的清单内 | `docker buildx imagetools inspect` |
| 每个镜像和架构的 CycloneDX SBOM | [GitHub](https://github.com/OneUptime/oneuptime/releases) 上的版本发布页 | 阅读它，或把它加载到 Dependency-Track 之类的工具中 |
| 针对每份 SBOM 的 Grype 漏洞报告，以及按严重程度汇总的摘要 | GitHub 上的版本发布页 | 阅读它 |

## 验证镜像的签名

每个镜像都用 [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) 以无密钥方式签名：签名证书指明 OneUptime 的发布工作流（由 GitHub 为它担保），签名记录在 Sigstore 的公开透明日志中。没有需要下载的密钥。

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

它会输出已验证的签名并以 `0` 退出；其他任何镜像，或签名之后被更改过的镜像，都会验证失败。同一条命令也可以检查 `ghcr.io/oneuptime/app`、Enterprise Edition 的 `enterprise-14.0.102` 标签以及其他所有镜像。除了多平台索引之外，每个平台的镜像也都有签名，因此像 `air-gap.sh save` 那样为单个平台保存的镜像，也能通过它的摘要验证。

## 验证 chart 的签名

每个版本都用 OneUptime 的密钥为 chart 签名，该密钥的指纹是 `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`。

:::steps
### 导入密钥

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

检查 `gpg --list-keys` 是否显示上面的指纹。

### 验证 chart

`air-gap.sh save` 会把 chart 和它的 `.prov` 文件并排放在离线包的 `chart` 文件夹中：

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

它会输出签名密钥和 chart 的哈希；如果 chart 被更改过，验证就会失败。
:::

## 读取镜像的 SBOM 和来源证明

每个镜像都带有在构建时写入的 SPDX SBOM 和 SLSA 来源证明：

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

GitHub 上的每个版本还会为每个镜像和架构附上一份 CycloneDX SBOM，文件名形如 `app-14.0.102-linux-amd64.cdx.json`，这样无需访问镜像仓库就能读取镜像包含的内容。

## 漏洞报告

GitHub 上的每个版本都会为每份 CycloneDX SBOM 附上一份 Grype 报告，文件名形如 `app-14.0.102-linux-amd64.grype.json`，并附上按严重程度统计每个镜像发现数量的 `vulnerability-summary.md`。它们显示的是该版本发布当天已知的情况。要查看今天已知的情况，请用你自己的扫描器再次扫描同一份 SBOM，例如：

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

安全修复随新版本发布。OneUptime 在 [GitHub](https://github.com/OneUptime/oneuptime/security/advisories) 上发布安全公告，[更新检查](/docs/self-hosted/update-checks)会在某条公告影响你运行的版本时通知你的主管理员。

扫描 `oneuptime/browser-runner` 镜像时，还可能列出较新的 Firefox 或 Chromium 已修复的漏洞。[合成监视器](/docs/monitor/synthetic-monitor)在这些浏览器中运行，而浏览器随 Playwright 提供：只有 Playwright 带有较新的浏览器之后，OneUptime 才能提供它，这往往是在 Mozilla 或 Google 发布数周之后，届时 OneUptime 会在下一个版本中提供。这些浏览器只打开你自己的合成监视器访问的内容。在 Kubernetes 上，没有合成监视器的探测器可以不用这个镜像：在你的 Helm values 中将 `probes.<name>.browserRunner.enabled` 设为 `false`。

## 带进隔离网络后检查离线包

`air-gap.sh push` 在推送任何内容之前，都会依据离线包的 `SHA256SUMS` 检查其中的每个文件，因此传输途中被更改的文件会被发现。要手动检查：

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## 后续步骤

:::cards
- [离线（气隙）安装](/docs/installation/air-gapped): 把版本带进没有互联网的网络。
- [加固指南](/docs/self-hosted/hardening): 为受监管的网络加固安装。
- [NIST SP 800-53 控制项映射](/docs/self-hosted/nist-800-53): OneUptime 涵盖什么，以及哪些仍由你负责。
:::
