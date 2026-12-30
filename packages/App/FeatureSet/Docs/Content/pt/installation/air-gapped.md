# Instalação air-gapped

Instale o OneUptime em um cluster Kubernetes sem rota para a internet, ou em um servidor próprio com o [Docker Compose](#docker-compose). Você leva para a rede isolada as imagens de uma versão e o chart do Helm assinado dela, aponta o chart para o seu próprio registry e licencia a Enterprise Edition offline. As imagens e o chart são os mesmos de qualquer outra instalação: não existe uma edição air-gapped separada.

:::cards
- [Levar a versão para a rede isolada](#levar-a-versão-para-a-rede-isolada): Um script salva cada imagem e o chart, e os carrega no seu registry.
- [Instalar a partir do seu registry](#instalar-a-partir-do-seu-registry): Os values que apontam o chart para dentro.
- [Licenciar a Enterprise Edition offline](#licenciar-a-enterprise-edition-offline): Um token assinado, verificado dentro da instalação.
- [O que ainda sai da rede](#o-que-ainda-sai-da-rede): Cada conexão que resta, e o que usar no lugar.
- [Docker Compose](#docker-compose): Instale e atualize um único servidor a partir de um pacote, ou do seu próprio registry.
:::

## Antes de começar

- **Uma máquina conectada** que alcance a internet, com o [Helm 3](https://helm.sh/docs/intro/install/) e uma das ferramentas `crane`, `skopeo` ou `docker` para copiar imagens.
- **Um registry dentro da rede isolada** do qual o seu cluster baixa as imagens, e um pull secret do Kubernetes para ele, se ele pedir credenciais.
- **Uma máquina dentro da rede isolada** que alcance esse registry, com a mesma ferramenta de imagens, e `helm` e `kubectl` para o cluster.

## Levar a versão para a rede isolada

:::steps
### Baixar o script

Na máquina conectada, baixe o script que todo OneUptime serve, inclusive o OneUptime Cloud:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Ver o que a versão executa

```bash
bash air-gap.sh images --version 14.0.102
```

Ele baixa o chart da versão e imprime cada imagem que ela executa: as do próprio OneUptime, e as imagens do PostgreSQL, do ClickHouse e do Valkey que o chart implanta. Adicione `--values values.yaml` para que as imagens de tudo o que os seus values ativam, como o PgBouncer, o vLLM ou os operadores de banco de dados, também sejam listadas, e `--edition enterprise` para a Enterprise Edition.

### Verificar as assinaturas

Enquanto o Sigstore ainda puder ser alcançado, verifique se cada imagem e o chart são os que o OneUptime publicou: veja [Segurança da cadeia de suprimentos](/docs/self-hosted/supply-chain-security).

### Salvar o pacote

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Ele grava a pasta `oneuptime-air-gap-14.0.102`: cada imagem como um arquivo, o chart com a assinatura dele, o `diagnose.sh`, que verifica a instalação depois que ela estiver rodando, e o `SHA256SUMS`, uma soma de verificação de cada arquivo. Ele salva imagens `linux/amd64`; adicione `--platform linux/arm64` para um cluster Arm.

### Levar a pasta para o outro lado

Copie a pasta inteira para dentro da rede isolada, do jeito que a sua rede permitir. Nada nela precisa de internet do outro lado.

### Enviar o pacote para o seu registry

Na máquina dentro da rede isolada:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Ele primeiro verifica cada arquivo com o `SHA256SUMS` e para, sem enviar nada, se algum não bater. Depois envia cada imagem para o seu registry com o mesmo nome e a mesma tag, e imprime os values que apontam o chart para ele. Adicione `--insecure` se o `crane` ou o `skopeo` precisarem alcançar um registry com um certificado em que eles não confiam.
:::

## Instalar a partir do seu registry

Estes values levam cada imagem para o seu registry com uma única configuração, `global.imageRegistry`, e desligam cada conexão que o OneUptime faz por conta própria:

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

| Configuração | O que faz |
| --- | --- |
| `global.imageRegistry` | Pega do seu registry as imagens do OneUptime (inclusive a do Runner, que os Jobs de kubectl do chart também executam) e as imagens do PostgreSQL, do ClickHouse, do Valkey, do PgBouncer e do vLLM, com os nomes que o `air-gap.sh push` usou. |
| `image.tag` | Fixa a versão que você levou para a rede isolada. |
| `imagePullSecrets` | Dá a cada pod que o chart executa o pull secret do seu registry. |
| `updateCheck.disabled` | Interrompe a verificação diária de novas versões e de avisos de segurança na API do GitHub. Veja [Verificações de atualização e segurança](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Interrompe o check-in diário com o `oneuptime.com`, e a oferta, no formulário de cadastro, de receber dele e-mails sobre novas versões. |
| `dnsConfig.nameservers` | Deixa de fora os resolvedores públicos que as sondas usam como alternativa, para que cada consulta fique no seu próprio DNS. |
| `probes.one.internetAccessCheckEnabled` | Impede que a sonda pergunte a sites conhecidos, como `google.com`, se ela ainda alcança a internet: ela reporta toda verificação com falha como ela é. Em uma [sonda personalizada](/docs/probe/custom-probe) dentro da rede isolada, defina `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Deixa os monitores e os webhooks alcançarem endereços privados, que é o que todo endereço dentro da rede isolada é. Veja [Acesso à rede privada](/docs/self-hosted/private-network-access). |

Para a Enterprise Edition, adicione `type: enterprise-edition` em `image`. Depois instale a partir do chart que está no pacote:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> O `global.imageRegistry` deixa como está uma imagem cujo nome já inclui um registry, como a `ghcr.io/cloudnative-pg/postgresql` do CloudNativePG. O `air-gap.sh push` lista essas imagens: defina o value que nomeia cada uma, como `postgresOperator.cnpg.imageName`, com a cópia dela no seu registry. Os operadores que o chart pode instalar (KEDA, CloudNativePG e o operador de ClickHouse da Altinity) pegam o registry deles dos seus próprios values.

## Licenciar a Enterprise Edition offline

Uma instalação da Enterprise Edition sem rota para fora é ativada com um token de licença assinado em vez de uma chave de licença. Um administrador mestre lê o **ID da instância** em **Admin Dashboard > Configurações > Licença**, e o OneUptime emite um token para essa instância. A instalação verifica o token com as chaves de assinatura embutidas na versão e nunca contata o OneUptime. Veja [Ativação offline](/docs/self-hosted/enterprise#ativação-offline-instalações-isoladas-da-rede).

## Atualizar

As atualizações seguem o mesmo caminho. Salve o pacote da próxima versão com `air-gap.sh save --version`, leve-o para a rede isolada, envie-o, mude `image.tag` e leia as notas dessa versão em [Atualização](/docs/installation/upgrading) antes de executar `helm upgrade` com o novo chart. O chart executa as migrações do banco de dados em um Job próprio, dentro do seu cluster.

## Docker Compose

Um servidor que executa o OneUptime com o [Docker Compose](/docs/installation/docker-compose) recebe cada versão em um pacote próprio: cada imagem que os arquivos compose dele executam, inclusive as dos bancos de dados e as dos backups, e os arquivos da versão, que o `npm start` e o `npm run update` executam. O mesmo script o salva na máquina conectada e o carrega no servidor. Na máquina conectada, ele precisa do git e de uma ferramenta de imagens, não do Helm; o servidor precisa do mesmo que toda instalação com Docker Compose: Docker com Docker Compose, git e Node.js.

:::steps
### Salvar a versão

Na máquina conectada:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Ele grava a pasta `oneuptime-air-gap-14.0.102`: cada imagem como um arquivo, os arquivos da versão como um repositório git que contém só essa versão, e o `SHA256SUMS`. Adicione `--edition enterprise` para a Enterprise Edition, e `--platform linux/arm64` para um servidor Arm. `--source` pega os arquivos da versão da sua própria cópia do repositório do OneUptime em vez do GitHub.

### Levar a versão até o servidor

Copie a pasta inteira para o servidor, do jeito que a sua rede permitir.

### Instalar a versão

No servidor:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Ele primeiro verifica cada arquivo com o `SHA256SUMS`, e para, sem mudar nada, se algum não bater. Depois carrega cada imagem no Docker com o nome pelo qual os arquivos compose a executam, faz o checkout dos arquivos da versão na nova pasta `oneuptime` e grava o `config.env` dela, com `APP_TAG` definido para a versão. Defina ali o `HOST` e as configurações abaixo, depois inicie o OneUptime: `cd oneuptime && npm start`.
:::

Estas configurações no `config.env` desligam cada conexão que o OneUptime faz por conta própria, como fazem os values do chart acima:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

As conexões que restam são as de [O que ainda sai da rede](#o-que-ainda-sai-da-rede). As configurações delas também estão no `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` para o login do MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` para as verificações de revogação de certificados, e `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` ou `CLAMAV_HOST` para o ClamAV.

### Atualizar a partir de um pacote

Salve a próxima versão do mesmo jeito, leve a pasta dela para o outro lado e execute na pasta da instalação:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Antes de mudar qualquer coisa, o `npm run update` verifica cada arquivo do pacote com o `SHA256SUMS`, e se o pacote contém a edição que esta instalação executa, para o processador deste servidor. Depois pega os arquivos da versão do pacote em vez do GitHub, passando pelas verificações que toda atualização faz: a proteção de versão principal, o backup e o espaço em disco. Ele carrega as imagens no Docker antes de os arquivos mudarem, pula o `docker compose pull`, define `APP_TAG` para a versão e a inicia. Leia antes as notas da versão em [Atualização](/docs/installation/upgrading), e avance uma versão principal por vez, com um pacote para cada uma. O `npm run rollback` volta do mesmo jeito, a partir do pacote da versão para a qual ele volta: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Quando o `npm run update` não consegue alcançar o GitHub e não tem pacote, ele diz isso, explica como atualizar a partir de um e não muda nada.

### Usar o seu próprio registry

Para baixar de um registry dentro da rede isolada em vez disso, envie o pacote para ele, como para o chart:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Depois defina `IMAGE_REGISTRY` no `config.env` com o registry, do jeito que o `push` o imprime:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

O Docker Compose então baixa dele cada imagem, inclusive as dos bancos de dados, com os nomes que o Docker Hub dá a elas, como `registry.example.com/oneuptime/app:14.0.102` e `registry.example.com/postgres:15`. O `backup.sh`, o `restore.sh` e a cópia dos backups para fora do servidor também pegam dele as imagens deles. Um registry com um caminho, como `registry.example.com:5000/oneuptime`, funciona do mesmo jeito. Vazio, as imagens vêm do Docker Hub.

Os arquivos da versão continuam chegando no pacote dela: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` os pega dele e também carrega as imagens dele com os nomes do seu registry, então nada é baixado. Com um espelho do repositório do OneUptime dentro da rede isolada como o `origin` da instalação, o `npm run update` pega os arquivos do espelho e baixa as imagens do seu registry, depois que você tiver enviado a versão para lá.

## O que ainda sai da rede

Com os values acima, o OneUptime não faz nenhuma conexão para fora da sua rede por conta própria. O que resta só sai quando alguém o configura ou o usa:

| Conexão | Quando | Dentro da rede isolada |
| --- | --- | --- |
| Push do app móvel | Alguém entra no app móvel do OneUptime neste servidor: o push passa pelo relay de push do OneUptime em `oneuptime.com`, ou pelo Expo com o seu próprio token. | Acione as pessoas por e-mail, por webhook ou por um servidor de chat na sua rede em vez disso. Veja [Notificações push](/docs/self-hosted/push-notifications). Em um celular Android, o app pode receber os acionamentos por um servidor de push que você mantém: veja [Alerte celulares sem Google](/docs/self-hosted/push-notifications#push-em-redes-isoladas-com-o-unifiedpush). Para alertas no celular em uma rede isolada, sem APNs/FCM, você também pode publicar diretamente em um broker MQTT interno com os [canais de notificação personalizados](/docs/self-hosted/custom-notification-channels#transporte-por-broker-mqtt) da Enterprise Edition. Combine-os com o [modelo Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), auditável, sem GMS e escrito em Kotlin puro, para alertas em dispositivos Android gerenciados por MDM. |
| Verificações DNSSEC dos monitores DNS | Um monitor DNS sem um servidor DNS próprio verifica o DNSSEC contra `8.8.8.8`. | Dê a cada monitor DNS o seu próprio servidor DNS. |
| Monitores de domínio | Eles leem os dados de registro dos servidores RDAP dos registros de domínio, encontrados pela IANA. | Deixe os monitores de domínio de fora. |
| Verificações de revogação de certificados | Para um monitor de um endereço `https`, a sonda pergunta ao emissor do certificado se ele o revogou, no endereço que o certificado indica. | Mantenha-as para os certificados da sua própria autoridade certificadora, que responde dentro da rede isolada. Para os de uma autoridade pública, defina `probes.one.certificateRevocationCheckEnabled: false`: sem isso, a sonda espera alguns segundos por cada emissor que não consegue alcançar. |
| Login do MCP | Os metadados de um cliente MCP que os nomeia por um endereço são lidos desse endereço. | Defina `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certificados | A instalação pede um certificado ao Let's Encrypt para o próprio endereço quando você ativa `ssl.provision`, e para o domínio próprio de uma página de status que não tem nenhum enviado. | Sirva o próprio endereço da instalação com o seu próprio certificado, a partir de `ssl.certificate.existingSecret` (veja [Usar o seu próprio certificado](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), e envie um certificado para o domínio de cada página de status. Para confiar em CAs de PKI internas no OneUptime, nos backups e armazenamento frio S3/Ceph/MinIO do ClickHouse e no SIP Voice Gateway sem desativar a verificação TLS, defina `ssl.trustedCaBundle` no Helm ou `TRUSTED_CA_CERTIFICATES_FILE` no Docker Compose. |
| Verificação de malware | Com `clamav.enabled`, o ClamAV do chart baixa as assinaturas dele de `database.clamav.net` ao iniciar, e as mantém atualizadas. | Aponte `clamav.privateMirror` para um espelho interno de assinaturas CVD (com `ssl.trustedCaBundle` para espelhos HTTPS com uma CA interna), defina `clamav.disableFreshclam: true` com assinaturas pré-carregadas em `clamav.existingSignaturesPvc`, ou execute o seu próprio daemon do ClamAV e defina `clamav.host` com o endereço dele. No Docker Compose, defina `CLAMAV_PRIVATE_MIRROR` ou `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrações | E-mail, SMS e chamadas, Slack e Microsoft Teams, modelos de IA hospedados: cada uma só depois que você a configura. | Use o seu próprio servidor de e-mail, um [Gateway de SMS e chamadas](/docs/self-hosted/sms-and-call-gateway) e um [modelo que você executa](/docs/ai/llm-provider). |

[Conexões que saem da sua rede](/docs/self-hosted/architecture#conexões-que-saem-da-sua-rede) lista cada conexão que uma instalação auto-hospedada faz, com a página de cada uma.

## Solução de problemas

:::details O push se interrompe com "does not match SHA256SUMS"
Um arquivo mudou no caminho. Copie a pasta de novo; o `push` não envia nada até que todos os arquivos batam. O `load` e o `npm run update` param do mesmo jeito, antes de carregar uma imagem ou mudar um arquivo.
:::

:::details Os pods ficam em ImagePullBackOff
Verifique se `imagePullSecrets` nomeia um secret que existe no namespace do release, e se `kubectl describe pod` mostra uma imagem do seu registry. Uma imagem que ainda nomeia outro registry é uma que o `global.imageRegistry` deixa como foi escrita: veja a nota em [Instalar a partir do seu registry](#instalar-a-partir-do-seu-registry).
:::

:::details Outra coisa não funciona
Execute o `diagnose.sh` do pacote em um computador cujo `kubectl` alcance o cluster: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Ele verifica os pods, os bancos de dados e o endereço que as pessoas abrem, e diz o que corrigir. Veja [Verificar a sua instalação](/docs/installation/kubernetes#verificar-a-sua-instalação).
:::

## Próximos passos

:::cards
- [Segurança da cadeia de suprimentos](/docs/self-hosted/supply-chain-security): Verifique cada imagem e o chart antes que eles atravessem.
- [Guia de hardening](/docs/self-hosted/hardening): Proteja a instalação para uma rede regulada.
- [Mapeamento NIST SP 800-53](/docs/self-hosted/nist-800-53): O que o OneUptime cobre, e o que continua com você.
- [Edição Enterprise](/docs/self-hosted/enterprise): Edições, licenciamento e ativação offline.
:::
