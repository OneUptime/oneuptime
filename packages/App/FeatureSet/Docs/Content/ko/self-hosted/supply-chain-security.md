# 공급망 보안

설치하는 것은 실행하기 전에 확인하세요. OneUptime의 모든 릴리스는 이미지와 Helm 차트에 서명하고, 각 이미지에 무엇이 들어 있는지와 그 안에서 알려진 취약점을 공개합니다. 무엇이든 에어갭 네트워크로 반입하기 전에, 인터넷에 연결되는 머신에서 확인하세요.

:::cards
- [이미지 서명](#이미지-서명-검증하기): OneUptime의 릴리스 워크플로에 연결된 Sigstore cosign.
- [차트 서명](#차트-서명-검증하기): `helm verify`로 확인하는 OneUptime의 키.
- [SBOM과 출처 증명](#이미지의-sbom과-출처-증명-읽기): 각 이미지에 들어 있는 것과 빌드된 방식.
- [취약점 보고서](#취약점-보고서): 출시된 날 각 이미지에서 알려져 있던 것.
:::

## 각 릴리스가 공개하는 것

| 항목 | 위치 | 확인 방법 |
| --- | --- | --- |
| Docker Hub와 GitHub Container Registry에 있는 Community Edition과 Enterprise Edition의 모든 이미지에 대한 서명 | 레지스트리의 각 이미지 옆 | `cosign verify` |
| OneUptime의 키로 서명된 Helm 차트 | `.prov` 파일이 함께 있는 차트 저장소 | `helm verify` |
| 각 이미지의 SPDX SBOM과 SLSA 출처 증명 | 레지스트리에 있는 각 이미지의 매니페스트 안 | `docker buildx imagetools inspect` |
| 이미지와 아키텍처별 CycloneDX SBOM | [GitHub](https://github.com/OneUptime/oneuptime/releases)의 릴리스 | 읽거나 Dependency-Track 같은 도구로 불러오기 |
| 각 SBOM에 대한 Grype 취약점 보고서와 심각도별 요약 | GitHub의 릴리스 | 읽기 |

## 이미지 서명 검증하기

각 이미지는 [cosign](https://docs.sigstore.dev/cosign/system_config/installation/)으로 키 없이 서명됩니다. 서명 인증서에는 GitHub가 보증하는 OneUptime의 릴리스 워크플로가 기록되고, 서명은 Sigstore의 공개 투명성 로그에 기록됩니다. 내려받을 키는 없습니다.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

검증된 서명을 출력하고 `0`으로 종료합니다. 다른 이미지나 서명 후에 변경된 이미지는 실패합니다. 같은 명령으로 `ghcr.io/oneuptime/app`, Enterprise Edition의 `enterprise-14.0.102` 태그, 그 밖의 모든 이미지를 확인할 수 있습니다. 멀티 플랫폼 인덱스뿐 아니라 각 플랫폼의 이미지도 서명되므로, `air-gap.sh save`가 저장하는 것처럼 한 플랫폼용으로 저장한 이미지도 다이제스트로 검증됩니다.

## 차트 서명 검증하기

모든 릴리스는 OneUptime의 키로 차트에 서명하며, 그 키의 지문은 `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`입니다.

:::steps
### 키 가져오기

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

`gpg --list-keys`가 위의 지문을 표시하는지 확인하세요.

### 차트 검증하기

`air-gap.sh save`는 차트와 그 `.prov` 파일을 번들의 `chart` 폴더에 나란히 둡니다:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

서명 키와 차트의 해시를 출력하며, 차트가 변경되었으면 실패합니다.
:::

## 이미지의 SBOM과 출처 증명 읽기

각 이미지에는 빌드할 때 기록된 SPDX SBOM과 SLSA 출처 증명이 들어 있습니다:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

GitHub의 각 릴리스에는 `app-14.0.102-linux-amd64.cdx.json` 같은 이름으로 이미지와 아키텍처별 CycloneDX SBOM도 첨부되므로, 레지스트리에 연결하지 않고도 이미지에 무엇이 들어 있는지 읽을 수 있습니다.

## 취약점 보고서

GitHub의 각 릴리스에는 CycloneDX SBOM마다 `app-14.0.102-linux-amd64.grype.json` 같은 이름의 Grype 보고서와, 각 이미지의 발견 사항을 심각도별로 세는 `vulnerability-summary.md`가 첨부됩니다. 이 보고서들은 릴리스가 출시된 날 알려져 있던 것을 보여 줍니다. 오늘 알려진 것을 보려면 같은 SBOM을 자체 스캐너로 다시 스캔하세요. 예:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

보안 수정 사항은 새 릴리스로 제공됩니다. OneUptime은 [GitHub](https://github.com/OneUptime/oneuptime/security/advisories)에 보안 권고를 게시하며, 실행 중인 버전에 영향을 주는 권고가 있으면 [업데이트 확인](/docs/self-hosted/update-checks)이 마스터 관리자에게 알립니다.

`oneuptime/browser-runner` 이미지를 스캔하면 더 새로운 Firefox나 Chromium에서 수정된 취약점도 나올 수 있습니다. [합성 모니터](/docs/monitor/synthetic-monitor)는 이 브라우저에서 실행되며, 브라우저는 Playwright와 함께 제공됩니다. OneUptime은 Playwright에 더 새로운 브라우저가 들어온 뒤에야 이를 제공할 수 있는데, Mozilla나 Google이 출시하고 몇 주가 지난 뒤인 경우가 많으며, 그때 다음 릴리스에서 제공합니다. 이 브라우저는 직접 만든 합성 모니터가 방문하는 것만 엽니다. Kubernetes에서 합성 모니터가 없는 프로브는 이 이미지 없이도 실행할 수 있습니다. Helm 값에서 `probes.<name>.browserRunner.enabled`를 `false`로 설정하세요.

## 반입한 후 번들 확인하기

`air-gap.sh push`는 무엇이든 푸시하기 전에 번들의 모든 파일을 `SHA256SUMS`와 대조하므로, 반입하는 도중에 바뀐 파일을 잡아냅니다. 직접 확인하려면:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## 다음 단계

:::cards
- [에어갭 설치](/docs/installation/air-gapped): 인터넷이 없는 네트워크로 릴리스를 반입합니다.
- [보안 강화 가이드](/docs/self-hosted/hardening): 규제 대상 네트워크에 맞게 설치를 강화합니다.
- [NIST SP 800-53 통제 매핑](/docs/self-hosted/nist-800-53): OneUptime이 다루는 것과 직접 책임지는 것.
:::
