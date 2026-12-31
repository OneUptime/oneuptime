# Segurança da cadeia de suprimentos

Verifique o que você instala antes que rode: cada versão do OneUptime assina as imagens e o chart do Helm dela, e publica o que cada imagem contém e as vulnerabilidades conhecidas nela. Verifique-os numa máquina que alcance a internet, antes que qualquer coisa entre numa rede isolada.

:::cards
- [Assinaturas das imagens](#verificar-a-assinatura-de-uma-imagem): O cosign do Sigstore, vinculado ao workflow de publicação do OneUptime.
- [Assinatura do chart](#verificar-a-assinatura-do-chart): A chave do OneUptime, verificada com `helm verify`.
- [SBOMs e procedência](#ler-o-sbom-e-a-procedência-de-uma-imagem): O que cada imagem contém, e como ela foi construída.
- [Relatórios de vulnerabilidades](#relatórios-de-vulnerabilidades): O que se conhecia em cada imagem no dia em que ela foi lançada.
:::

## O que cada versão publica

| O quê | Onde | Como verificar |
| --- | --- | --- |
| Uma assinatura para cada imagem, da Community Edition e da Enterprise Edition, no Docker Hub e no GitHub Container Registry | Ao lado de cada imagem no registry | `cosign verify` |
| O chart do Helm, assinado com a chave do OneUptime | O repositório de charts, com o arquivo `.prov` dele | `helm verify` |
| Um SBOM SPDX e uma atestação de procedência SLSA em cada imagem | Dentro do manifesto de cada imagem no registry | `docker buildx imagetools inspect` |
| Um SBOM CycloneDX para cada imagem e arquitetura | A versão no [GitHub](https://github.com/OneUptime/oneuptime/releases) | Leia-o, ou carregue-o numa ferramenta como o Dependency-Track |
| Um relatório de vulnerabilidades do Grype para cada um desses SBOMs, e um resumo por gravidade | A versão no GitHub | Leia-o |

## Verificar a assinatura de uma imagem

Cada imagem é assinada com o [cosign](https://docs.sigstore.dev/cosign/system_config/installation/), sem chave: o certificado de assinatura nomeia o workflow de publicação do OneUptime, que o GitHub atesta, e a assinatura fica registrada no log público de transparência do Sigstore. Não há nenhuma chave para baixar.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Ele imprime a assinatura verificada e sai com `0`; qualquer outra imagem, ou uma alterada depois de assinada, falha. O mesmo comando verifica `ghcr.io/oneuptime/app`, as tags `enterprise-14.0.102` da Enterprise Edition e todas as outras imagens. A imagem de cada plataforma é assinada, além do índice multiplataforma, então uma imagem salva para uma só plataforma, como o `air-gap.sh save` as salva, também é verificada pelo digest dela.

## Verificar a assinatura do chart

Toda versão assina o chart com a chave do OneUptime, cuja impressão digital é `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importar a chave

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Verifique se `gpg --list-keys` mostra a impressão digital acima.

### Verificar o chart

O `air-gap.sh save` guarda o chart e o arquivo `.prov` dele lado a lado na pasta `chart` do pacote:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Ele imprime a chave de assinatura e o hash do chart, e falha se o chart foi alterado.
:::

## Ler o SBOM e a procedência de uma imagem

Cada imagem traz um SBOM SPDX e uma atestação de procedência SLSA, gravados quando ela foi construída:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Cada versão no GitHub também anexa um SBOM CycloneDX para cada imagem e arquitetura, com um nome como `app-14.0.102-linux-amd64.cdx.json`, para que você possa ler o que uma imagem contém sem acessar um registry.

## Relatórios de vulnerabilidades

Cada versão no GitHub anexa um relatório do Grype para cada SBOM CycloneDX, com um nome como `app-14.0.102-linux-amd64.grype.json`, e o `vulnerability-summary.md`, que conta as descobertas de cada imagem por gravidade. Eles mostram o que se conhecia no dia em que a versão foi lançada. Para ver o que se conhece hoje, analise o mesmo SBOM de novo com o seu próprio scanner, por exemplo:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

As correções de segurança chegam em versões novas. O OneUptime publica os avisos dele no [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), e a [verificação de atualizações](/docs/self-hosted/update-checks) avisa os seus administradores mestres quando algum afeta a versão que você executa.

Uma análise da imagem `oneuptime/browser-runner` também pode listar vulnerabilidades que um Firefox ou Chromium mais novo corrige. Os [monitores sintéticos](/docs/monitor/synthetic-monitor) são executados nesses navegadores, que vêm com o Playwright: o OneUptime só pode entregar um mais novo quando o Playwright o tem, muitas vezes semanas depois que a Mozilla ou o Google lançam o deles, e então faz isso na próxima versão. Os navegadores abrem apenas o que os seus próprios monitores sintéticos visitam. No Kubernetes, uma sonda sem monitores sintéticos pode dispensar a imagem: defina `probes.<name>.browserRunner.enabled` como `false` nos seus valores do Helm.

## Verificar um pacote depois de levá-lo para a rede isolada

O `air-gap.sh push` verifica cada arquivo de um pacote com o `SHA256SUMS` dele antes de enviar qualquer coisa, então um arquivo alterado no caminho é detectado. Para verificar manualmente:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Próximos passos

:::cards
- [Instalação air-gapped](/docs/installation/air-gapped): Leve uma versão para uma rede sem internet.
- [Guia de hardening](/docs/self-hosted/hardening): Proteja a instalação para uma rede regulada.
- [Mapeamento NIST SP 800-53](/docs/self-hosted/nist-800-53): O que o OneUptime cobre, e o que continua com você.
:::
