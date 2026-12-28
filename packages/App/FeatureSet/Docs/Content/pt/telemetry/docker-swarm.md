# Agente Docker Swarm

O agente Docker Swarm do OneUptime monitora um cluster Docker Swarm: os nós, serviços, tarefas, stacks, redes overlay, secrets, configs e volumes, além das métricas e dos logs de cada contêiner. Você o executa com o Docker Compose em um nó manager do swarm, e o cluster aparece no OneUptime com tudo isso. Os [monitores Docker Swarm](/docs/monitor/docker-swarm-monitor) alertam sobre o que chega.

:::cards
- [Instalar o agente](#instale-o-agente): O script de instalação ou o Docker Compose, em um nó manager.
- [O que o agente coleta](#o-que-o-agente-coleta): O inventário, as contagens do cluster e as métricas e logs dos contêineres.
- [Agente de IA](#agente-de-ia): Deixe a OneUptime AI ler o swarm enquanto investiga.
- [Solução de problemas](#solução-de-problemas): Um script de diagnóstico, e os problemas mais comuns.
:::

## Como funciona

O agente são três contêineres, todos definidos em um único `docker-compose.yml`:

1. **Coletor**: um OpenTelemetry Collector que lê `docker_stats` para as métricas de cada contêiner, acompanha os arquivos de log dos contêineres e acompanha o arquivo de snapshot do inventário. Ele marca tudo com o nome do seu cluster (`docker.swarm.cluster.name`), e as métricas de cada tarefa com o serviço e o nó dela, e envia ao OneUptime por OTLP.
2. **Poller de inventário**: um pequeno sidecar com `curl` e `jq` que, a cada 5 minutos, percorre a API do manager do swarm (`/nodes`, `/services`, `/tasks`, `/networks`, `/secrets`, `/configs`, `/volumes`) e deduz os stacks a partir do rótulo de serviço `com.docker.stack.namespace`. Ele grava uma linha JSON por objeto para o coletor encaminhar. A cada minuto ele também lê se cada nó está pronto e quantas réplicas cada serviço quer e executa, e grava isso como métricas (a partir da versão 0.161.3 dos arquivos do agente).
3. **Agente de IA**: `oneuptime-docker-swarm-ai-agent`, que executa os comandos `docker` que a OneUptime AI pede enquanto investiga um incidente ou alerta neste cluster. Ele é somente leitura, a menos que você permita correções (veja [Agente de IA](#agente-de-ia)).

```mermaid title="Três contêineres em um nó manager"
flowchart TB
    api["API do Docker Engine<br/>no manager"]
    files["Estatísticas e arquivos<br/>de log dos contêineres"]
    poller["Poller de inventário"] -->|"a cada 5 minutos"| api
    poller -->|"Linhas JSON em<br/>um volume compartilhado"| collector["Coletor"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"investiga um incidente<br/>ou alerta"| ai["Agente de IA do Docker Swarm"]
    ai -->|"comandos docker"| api
```

O cluster se registra com os primeiros dados, com o nome de cluster que você configurar.

## Antes de começar

- Um nó **manager** do swarm para executar o agente: o poller de inventário e o agente de IA chamam endpoints da API que só os managers respondem.
- Docker Engine 20.10 ou mais recente com o plugin Docker Compose v2.
- Uma chave de ingestão. Crie uma em **Configurações do projeto → Telemetria e APM → Chaves de ingestão** e copie o valor.
- HTTPS de saída do nó para a sua URL do OneUptime.

### Onde executar o agente

Execute-o em um nó manager. O coletor relata os contêineres do nó em que roda, então, para as métricas de contêiner de todos os nós, execute o coletor em cada nó, todos com o mesmo `DOCKER_SWARM_CLUSTER_NAME`; o poller de inventário e o agente de IA só precisam rodar em um manager. `install.sh` deixa o agente de IA de fora em um nó que não é manager (e remove um que tenha instalado lá antes). Um agente de IA iniciado mesmo assim em um worker nunca se registra para o cluster: ele espera até o nó dele ser um manager, então não consegue tirar o lugar do agente de IA do manager. Vai implantar o agente como um stack do swarm em vez de usar o Compose? Mantenha o poller de inventário e o agente de IA em managers com a restrição `node.role == manager`.

## Instale o agente

:::steps
### Instale e inicie o agente

Cada instância do OneUptime fornece o script de instalação e os arquivos do agente da própria versão: os comandos abaixo os baixam de `https://oneuptime.com`, então em uma instância auto-hospedada substitua esse endereço pela sua URL. O script de instalação é salvo primeiro como `install.sh`, para que você possa lê-lo antes de executá-lo.

:::tabs
@tab install.sh
Baixe o script de instalação e execute-o em um nó manager:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

O script pede a sua URL do OneUptime, a chave de ingestão e um nome para o cluster. Ele instala em `/opt/oneuptime-docker-swarm-agent`, grava um arquivo `.env` que só o dono pode ler, com o nome de host do nó como `DOCKER_SWARM_NODE_NAME`, e inicia os três contêineres. Adicione `--no-ai-agent` para deixar o agente de IA de fora.
@tab Docker Compose
Baixe `docker-compose.yml`, `otel-collector-config.yaml` e `inventory-snapshot.sh` do seu OneUptime para uma pasta nova em um nó manager:

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

Crie um arquivo `.env` ao lado deles. Ele guarda a chave de ingestão, então mantenha-o privado com `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

Adicione a ele o nome do nó. O coletor o marca nas métricas dos contêineres do nó:

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

Inicie o agente:

```bash
docker compose up -d
```
:::

### Verifique se o agente está em execução

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` lista três contêineres: o coletor (`oneuptime-docker-swarm-agent`), o poller de inventário (`oneuptime-docker-swarm-inventory`) e o agente de IA (`oneuptime-docker-swarm-ai-agent`).

### Encontre o cluster no OneUptime

Abra **Produtos → Infraestrutura → Docker Swarm → Todos os clusters**. O cluster aparece em poucos minutos, e as páginas **Nós**, **Serviços**, **Tarefas**, **Stacks**, **Redes**, **Segredos**, **Configs** e **Volumes** dele são preenchidas depois do primeiro snapshot do inventário, em até 5 minutos. A página **Topologia** do cluster desenha as suas stacks, serviços, tarefas e nós em um único mapa: veja [Topologia](/docs/telemetry/topology#abrir-o-mapa-próprio-de-um-recurso).
:::

## Variáveis de ambiente

O script de instalação grava as quatro primeiras em `/opt/oneuptime-docker-swarm-agent/.env`; uma instalação com o Docker Compose as lê do `.env` ao lado de `docker-compose.yml`. Adicione ou mude qualquer uma delas ali e depois execute `docker compose up -d` nessa pasta.

| Variável | Obrigatória | Descrição |
| --- | --- | --- |
| `ONEUPTIME_URL` | Sim | A sua URL do OneUptime, como `https://oneuptime.com` ou a sua instância auto-hospedada. Use `http://` e a porta dela se a instância for só HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Sim | A chave de ingestão de **Configurações do projeto → Telemetria e APM → Chaves de ingestão**. |
| `DOCKER_SWARM_CLUSTER_NAME` | Não | O nome do cluster no OneUptime, e a chave pela qual os dados de cada nó se juntam: marcado em tudo como o atributo de recurso `docker.swarm.cluster.name`. Mantenha-o estável: mudá-lo depois registra um segundo cluster. O padrão é `docker-swarm`. |
| `DOCKER_SWARM_NODE_NAME` | Não | O nome do nó, marcado nas métricas e nos logs dos contêineres dele como o atributo de recurso `docker.swarm.node.name`, pelo qual um [monitor Docker Swarm](/docs/monitor/docker-swarm-monitor#configurações-do-monitor) filtra. O script de instalação o define como o nome de host do nó, como `docker node ls` o mostra. Vazio: nenhum nome de nó é marcado. |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | Não | Com que frequência o poller de inventário tira um snapshot, em segundos. O padrão é `300`. |
| `DOCKER_API_VERSION` | Não | A versão da API do Docker Engine que o coletor e o poller de inventário falam. Vazia por padrão: eles usam a do próprio daemon, então todo Docker Engine a partir do 20.10 funciona. Defina-a só para fixar uma versão (veja [Solução de problemas](#solução-de-problemas)). O agente de IA a negocia, a menos que você defina uma. |
| `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5` | Não | Operators do coletor próprios, cada um em JSON, para um formato de log que o agente não lê. Veja [Lendo um formato de log próprio](#lendo-um-formato-de-log-próprio). |

As configurações próprias do agente de IA estão em [Agente de IA](#agente-de-ia).

## O que o agente coleta

| Sinal | Origem | Onde aparece |
| --- | --- | --- |
| Os nós, serviços, tarefas, stacks, redes, secrets, configs e volumes | O poller de inventário, a partir da API do manager do swarm | As listas e páginas de detalhes do cluster |
| Contagens do cluster (nós prontos, tarefas em execução, serviços, stacks, …) | O mesmo snapshot | Os chips de contagem da visão geral e os badges do menu lateral |
| Se cada nó está pronto e as réplicas de cada serviço, a cada minuto | O poller de inventário, como as métricas `docker.swarm.node.ready`, `docker.swarm.service.replicas.desired` e `docker.swarm.service.replicas.running` | Os alertas Node Not Ready e Service Replicas Mismatch, e a página **Métricas** |
| CPU, memória, número de processos e tempo de atividade dos contêineres | O receiver `docker_stats` | A página **Métricas** |
| Logs stdout e stderr dos contêineres | O receiver `filelog` | A página **Registros** |

As métricas de cada tarefa trazem a identidade do contêiner dela, que o receiver `docker_stats` adiciona (`container.name`, `container.image.name`, `container.id` e `container.runtime=docker`), o serviço dela e o ID do nó dela, que o coletor copia dos rótulos que o Swarm coloca na tarefa (`docker.swarm.service.name` e `docker.swarm.node.id`), e o nome do nó dela, a partir de `DOCKER_SWARM_NODE_NAME` (`docker.swarm.node.name`). Os [monitores Docker Swarm](/docs/monitor/docker-swarm-monitor#configurações-do-monitor) filtram por eles.

### Como ele difere do agente Docker

O [agente Docker](/docs/telemetry/docker-host) modela um único host e marca `host.name` em tudo. O agente Docker Swarm marca `docker.swarm.cluster.name` e nunca `host.name`, de propósito: assim o OneUptime arquiva os dados sob o cluster do swarm, em vez de registrar cada nó como um host próprio.

## O que as páginas do cluster mostram

As páginas do cluster leem o mesmo inventário e o avaliam pelas regras do próprio Docker, como fazem `docker node ls` e `docker service ls`, então a visão geral, as listas e a página própria de um nó, de um serviço ou de uma tarefa sempre concordam:

- **Visão geral**: a saúde do swarm, e **Requer atenção**: o que está quebrado ou precisa de atenção, o mais urgente primeiro, cada um com o motivo e o próprio erro do Docker. Um nó fora do ar, um manager que os outros não alcançam, um swarm prestes a perder a maioria dos managers, um serviço sem nenhuma réplica em execução ou com réplicas faltando, uma atualização gradual pausada ou revertida, tarefas que falham sem parar. Abaixo, cada nó de relance.
- **Nós**, **Serviços** e **Tarefas**: o estado de cada linha com as mesmas palavras e cores, com o motivo.
- A página própria de um nó, de um serviço ou de uma tarefa: o que precisa de atenção, as tarefas, o que está aberto sobre ele, os alertas que o acompanham, com um passo para ativá-los, e o que o Docker informa sobre ele.

## Marcar o cluster com rótulos do projeto

Um atributo de recurso que começa com `oneuptime.label.` vira um rótulo do projeto no cluster: `oneuptime.label.<dimension>=<value>` é o rótulo `<dimension>:<value>`. Adicione os atributos ao processador `resource` em `otel-collector-config.yaml`, ao lado de `docker.swarm.cluster.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

O coletor só lê a configuração quando inicia: execute `docker compose restart oneuptime-docker-swarm-agent`. O cluster passa então a mostrar os rótulos `team:platform` e `env:production`. Os rótulos são comparados sem diferenciar maiúsculas e minúsculas, então um rótulo `Production` existente é reutilizado em vez de duplicado, e o agente nunca remove um rótulo que alguém adicionou no OneUptime.

## Lendo um formato de log próprio

O agente lê os níveis dos formatos que a maioria dos programas escreve. Para um formato que ele não lê, como um interno, dê a ele até cinco operators do coletor próprios, cada um em JSON em `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5`. Eles são executados em cada linha de log de contêiner depois que o agente leu o contêiner e o fluxo dela, e antes que ele leia o nível da linha. Para definir o nível de uma linha, escreva-o em `attributes.severity_text` como uma palavra que o agente lê, por exemplo `ERROR`, `warn` ou `critical`, e passe a linha para `severity-router`, o primeiro passo do agente. Um operator que define ele mesmo a severidade, como um `severity_parser`, tem o resultado sobrescrito: o agente lê o nível de cada linha depois dos seus operators.

Para linhas como `<<E>> payment failed`, cuja letra é o nível, execute o script de instalação com o operator definido:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

O script grava cada operator em `.env` entre aspas simples e os verifica com o próprio `validate` do coletor antes de substituir o `.env` que você tem. Se o coletor os recusar, o script para com a mensagem do coletor, e o agente continua rodando com o que tinha. Um operator que está no `.env` continua lá quando você executa o script de novo sem ele; um que contém uma aspa simples é recusado, já que o `.env` não consegue guardá-lo.

Com o Docker Compose, coloque-os no `.env` ao lado de `docker-compose.yml`, cada valor entre aspas simples, e execute `docker compose up -d`. O serviço `oneuptime-docker-swarm-agent-config-check` faz a mesma verificação primeiro, e o agente só inicia se ela passar.

[Agente Kubernetes](/docs/telemetry/kubernetes-agent#lendo-um-formato-de-log-próprio) explica os operators do exemplo, que o agente Kubernetes também aceita.

## Execute como um serviço do systemd

Para iniciar o agente junto com o nó e reiniciá-lo quando falhar, instale a unidade do systemd dele. Ela supõe que o agente fica em `/opt/oneuptime-docker-swarm-agent`, onde o script de instalação o coloca:

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## Atualizando o agente

O agente relata a versão dos seus arquivos: a versão do coletor que eles executam, com o último número aumentando sempre que o OneUptime muda os arquivos e não o coletor. Quando ela é mais antiga que a versão que esta versão do OneUptime entrega, um sinal de aviso aparece ao lado da versão do agente na página **Visão geral** do cluster. Selecione-o para ver estes comandos.

Execute o script de instalação de novo no nó manager e responda às perguntas dele com a mesma URL, a mesma chave e o mesmo nome de cluster. Ele baixa os arquivos mais recentes, baixa as imagens e reinicia o agente:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

O script grava `.env` de novo a partir das suas respostas. Ele mantém só as listas de alvos do agente de IA, o que a IA pode fazer (`ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`) e os seus operators de log (`ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5`): adicione de volta qualquer variável que você mesmo definiu, como `DOCKER_API_VERSION`. Ativou as correções de IA? Execute-o como `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` para mantê-las ativadas. Deixou o agente de IA de fora? Passe `--no-ai-agent` de novo.

Com o Docker Compose, baixe de novo os três arquivos na pasta do agente (depois refaça qualquer alteração que você tenha feito em `docker-compose.yml`), baixe as imagens e reinicie:

```bash
docker compose pull
docker compose up -d --force-recreate
```

A versão do coletor está fixada nos arquivos, então só baixar as imagens não faz o agente avançar.

## Desinstalando o agente

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## Agente de IA

O `docker-compose.yml` do swarm (e o `install.sh`) também executa o **Agente de IA do Docker Swarm**: um terceiro contêiner, `oneuptime-docker-swarm-ai-agent` (imagem `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), que executa os comandos `docker` somente leitura que a OneUptime AI pede enquanto investiga um incidente ou alerta neste cluster — `docker node ls`, `docker service ps web --no-trunc`, `docker service logs --tail 200 web` — e, só se você permitir, aplica correções como um reinício gradual de um serviço específico. Ele lê as mesmas `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` e `DOCKER_SWARM_CLUSTER_NAME` que o coletor, então atende exatamente a este cluster, e aparece na página **IA → Agente de IA** do cluster no OneUptime.

- **As investigações de IA vêm ativadas por padrão.** Assim que o agente se conecta, a OneUptime AI investiga com ele os incidentes e alertas deste cluster, e a **Visão geral** do cluster mostra o status do agente. Para parar, defina `ONEUPTIME_AI_INVESTIGATION=false` onde o agente é executado (**Alterar**, em **O que a IA pode fazer** na página do agente de IA, mostra como), ou deixe o agente de fora.
- Como o poller de inventário, ele **precisa rodar em um nó manager**: comandos de nós, serviços e tarefas só existem nos managers. Em um worker, ele não executa nada e não se registra para o cluster até o nó ser um manager (o `/status` dele diz por quê). Execute um por cluster.
- Ele é **somente leitura**, a menos que você defina `ONEUPTIME_AI_ALLOW_WRITES=true` em `.env` e execute `docker compose up -d` (ou execute `install.sh` com ela; o instalador grava `ONEUPTIME_AI_ALLOW_WRITES`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, `ONEUPTIME_AI_WRITE_TARGETS` e `ONEUPTIME_AI_PROTECTED_TARGETS` do ambiente dele em `.env`, e uma nova execução mantém o que `.env` já tem para as quatro últimas, a menos que você passe essa variável, mesmo vazia); `ONEUPTIME_AI_WRITE_TARGETS` (globs de nomes de serviços e nós, por exemplo `web_*,api_*`) limita o que uma correção pode tocar. `ONEUPTIME_AI_FIXES`, no mesmo `.env`, diz como as correções rodam — `ask-for-approval` (uma pessoa aprova cada uma), `automatic` ou `bypass-approval` — e a página do agente de IA mostra isso somente leitura ([O que a IA pode fazer, definido pelo agente](/docs/ai/infrastructure-ai-agents#o-que-a-ia-pode-fazer-definido-pelo-agente)). Drenar um nó sempre exige a aprovação de uma pessoa, seja qual for o modo.
- Ele roda como root com o socket do Docker montado, porque o socket pertence ao root — e, em um manager, quem pode usar o socket controla o swarm inteiro, com `:ro` ou não. A política de comandos do agente é o limite: ele nunca cria nem remove serviços ou stacks, nunca mexe em secrets ou configs e nunca altera a si mesmo, o coletor, o poller de inventário ou qualquer coisa em `ONEUPTIME_AI_PROTECTED_TARGETS` (globs de nomes de serviços e nós).
- `install.sh --no-ai-agent` o deixa de fora; ou exclua o serviço `oneuptime-docker-swarm-ai-agent` do `docker-compose.yml`.

O que ele pode executar, como as correções funcionam e como solucionar problemas: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#clusters-docker-swarm).

## Solução de problemas

:::details Execute primeiro o script de diagnóstico
O agente vem com um script, [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh), que verifica a cadeia inteira: os contêineres, se o poller de inventário está em um manager (`docker node ls`), o arquivo de snapshot, o nome do cluster marcado em tudo, o formato do token, as métricas do próprio coletor e se o OneUptime aceita a chave de ingestão. Essa última verificação é a que mais importa. O OneUptime recusa uma chave inválida com `401` (`422` para uma chave desativada ou uma chave de navegador), e o coletor registra isso como uma linha `Exporting failed` por lote, fácil de passar despercebida. O script consulta `GET <url>/otlp/v1/validate` para obter direto um `200` (válida) ou `401` (inválida). Execute-o no nó manager:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details O cluster nunca aparece
Execute primeiro o script de diagnóstico. Caso contrário, leia os logs do coletor (`docker compose logs oneuptime-docker-swarm-agent`), verifique se `ONEUPTIME_INGESTION_KEY` e `ONEUPTIME_URL` em `.env` estão certos e se o nó alcança a sua URL do OneUptime.
:::

:::details Nenhum inventário aparece
Verifique se o poller de inventário roda em um manager: `docker node ls` precisa funcionar ali. Depois procure linhas `failed to emit ...` nos logs dele: `docker compose logs oneuptime-docker-swarm-inventory`.
:::

:::details O cluster passa a desconectado
Um cluster passa a desconectado quando o OneUptime não recebe nada dele por 15 minutos; o OneUptime verifica a cada 5 minutos, e o tempo em que ele mesmo não estava recebendo dados não conta. Garanta que o contêiner do coletor continue de pé: `docker compose ps` o mostra.
:::

:::details O coletor sai com "client version is too new"
Os logs do coletor mostram:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

A versão mais alta da API do daemon está abaixo da que o coletor pediu (o Docker Engine 20.10 para em `1.41`), então o receiver `docker_stats` não consegue iniciar e o contêiner reinicia em loop. O coletor negocia a versão com o daemon, a menos que `DOCKER_API_VERSION` indique uma, e os arquivos do agente anteriores à versão 0.161.2 fixavam `1.44`. [Atualize o agente](#atualizando-o-agente) e tire de `.env` qualquer `DOCKER_API_VERSION` com uma versão (ou deixe-a vazia, `DOCKER_API_VERSION=`), em cada nó onde o agente roda.

Para fixar uma versão mesmo assim, não passe da versão mais alta do daemon:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Defina `DOCKER_API_VERSION` com esse valor em `.env` e execute `docker compose up -d` em cada nó onde o agente roda. Daemons mais novos continuam servindo versões antigas da API, então a configuração continua funcionando depois de atualizar o Docker.
:::

:::details O cluster aparece com o nome errado
O nome do cluster vem de `DOCKER_SWARM_CLUSTER_NAME`. Mude-o em `.env` e execute `docker compose up -d`: um nome novo registra um cluster novo em vez de renomear o antigo.
:::

:::details A CPU das tarefas é uma linha plana
Um `otel-collector-config.yaml` antigo envia o valor de CPU calculado pelo próprio receiver `docker_stats`. Desde o coletor 0.150.0, o receiver o calcula a partir de uma única leitura de estatísticas: toda a CPU que um contêiner usou desde que iniciou, dividida por toda a CPU que o nó usou desde que foi ligado. A linha mal se move e não acompanha a carga, enquanto `container.cpu.usage.total` acompanha. Um agente assim relata a versão 0.161.0 ou anterior, então um sinal de aviso aparece ao lado da versão dele: baixe de novo os arquivos do agente como mostra [Atualizando o agente](#atualizando-o-agente). A partir da segunda leitura, o coletor passa a enviar a CPU que cada contêiner usou em cada intervalo de 30 segundos. As leituras já armazenadas ficam como estavam.
:::

:::details O inventário para de mudar
Os arquivos do agente anteriores à versão 0.161.3 começavam cada snapshot com os mesmos bytes, então o coletor tomava o novo snapshot de um swarm calmo por um que já tinha lido: as listas do cluster paravam de mudar e se esvaziavam 15 minutos depois de o agente iniciar. [Atualize o agente](#atualizando-o-agente) no manager em que roda o poller de inventário.
:::

## Próximos passos

:::cards
- [Monitor de Docker Swarm](/docs/monitor/docker-swarm-monitor): Alertas sobre nós, serviços, tarefas e contêineres.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): O que o agente de IA do Docker Swarm pode executar e como as correções funcionam.
- [Agente Docker](/docs/telemetry/docker-host): Monitore um único host Docker em vez disso.
:::
