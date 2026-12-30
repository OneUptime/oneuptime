# Agente VMware

O agente VMware do OneUptime monitora o VMware vSphere: vCenter Server, hosts ESXi, máquinas virtuais, datastores, clusters, pools de recursos e vSAN. É um OpenTelemetry Collector padrão cujo [receiver `vcenter`](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) lê a API do vSphere com um usuário somente leitura, marca cada métrica com o nome do seu vCenter e a envia ao OneUptime: nenhum plugin no vCenter e nada dentro das VMs. Os [monitores VMware](/docs/monitor/vmware-monitor) alertam sobre o que chega.

:::cards
- [Instalar o agente](#instale-o-agente): Um usuário somente leitura e depois o script de instalação, o Docker Compose ou o systemd.
- [O que o agente coleta](#o-que-o-agente-coleta): Cada objeto do vSphere, a identidade dele e as métricas dele.
- [Agente de IA](#agente-de-ia): Deixe a OneUptime AI ler o vCenter enquanto investiga.
- [Solução de problemas](#solução-de-problemas): Um script de diagnóstico, e os problemas mais comuns.
:::

## Como funciona

Um agente monitora um endpoint do vSphere: um **vCenter Server**, que cobre cada datacenter, cluster e host que ele gerencia, ou um **host ESXi autônomo** que nenhum vCenter gerencia. Execute um agente por vCenter. O coletor percorre o inventário inteiro uma vez por coleta (a cada 2 minutos por padrão) e envia um recurso por objeto. O mesmo arquivo do Compose executa ao lado dele o agente de IA do VMware, para a OneUptime AI. Prefere não usar Docker? O mesmo coletor, com a mesma configuração, também roda como serviço do systemd em qualquer máquina Linux.

```mermaid title="Do vSphere ao OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>ou um host ESXi"]
    collector["Coletor,<br/>receiver vcenter"] -->|"lê o inventário<br/>a cada 2 minutos"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"investiga um incidente<br/>ou alerta"| ai["Agente de IA do VMware"]
    ai -->|"comandos govc<br/>somente leitura"| vsphere
```

O vCenter se registra com os primeiros dados, com o nome que o agente marca em cada métrica como `vmware.vcenter.name`. Para monitorar um vCenter sem rodar o agente, veja [VMware sem agente](/docs/telemetry/vmware-agentless): uma das suas sondas coleta os mesmos dados com uma conta somente leitura.

## Antes de começar

- Docker Engine 20.10 ou mais recente com o plugin Docker Compose v2 ou, para instalar sem Docker, uma máquina Linux (x86_64 ou arm64) com systemd 235 ou mais recente. Em qualquer caso, a máquina precisa alcançar o vCenter por HTTPS (TCP 443).
- vCenter Server ou ESXi 7.0 ou mais recente: o receiver é compatível com o vSphere 7 e 8.
- Uma conta que possa criar um usuário do vSphere e atribuir a ele uma função no objeto vCenter de nível superior.
- Uma chave de ingestão. Crie uma em **Configurações do projeto → Telemetria e APM → Chaves de ingestão** e copie o valor.

### Onde executar o agente

O agente fala com o vCenter por HTTPS, então não precisa rodar perto dele e, de preferência, não deve rodar nem no vCenter Server Appliance nem em uma VM do cluster que ele observa: se esse cluster cair, o seu monitoramento cai junto. Uma pequena VM de gerenciamento em hardware separado, um host de monitoramento ou qualquer máquina que rode Docker (ou, sem Docker, qualquer máquina Linux com systemd) e alcance o vCenter na TCP 443 é o lugar certo. O listener de syslog opcional também precisa que os hosts ESXi alcancem o agente na porta de syslog (veja [Enviar o syslog do ESXi](#opcional-enviar-o-syslog-do-esxi)).

## Instale o agente

:::steps
### Criar o usuário somente leitura do vSphere

O agente só lê: o inventário, os contadores de desempenho e as estatísticas do vSAN. Dê a ele uma conta própria com a função integrada **Read-Only**, nunca um administrador.

:::tabs
@tab vSphere Client
1. Crie a conta: abra _Menu → Administration → Single Sign On → Users and Groups_, escolha o domínio `vsphere.local` (ou a sua fonte de identidade), clique em **Add**, nomeie o usuário como `oneuptime` e defina uma senha. O usuário fica então `oneuptime@vsphere.local`.
2. Atribua a função: selecione o objeto **vCenter Server** de nível superior no inventário _Hosts and Clusters_, abra a aba **Permissions**, clique em **Add**, escolha o usuário, defina a função como **Read-Only** e marque **Propagate to children**.
@tab govc
De uma máquina com credenciais de administrador:

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
De uma sessão conectada ao vCenter como administrador:

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
Para um host ESXi autônomo (sem vCenter), crie o usuário em _Host → Manage → Security & Users → Users_ e dê a ele a função Read-Only em _Host → Manage → Security & Users → Permissions_. Ou, no shell do host, execute `esxcli system account add` e depois `esxcli system permission set --id oneuptime --role ReadOnly`.
:::

> [!IMPORTANT]
> A propagação é a parte que as pessoas esquecem. O receiver percorre datacenters, clusters, hosts, VMs, datastores e pools de recursos, e todo objeto que o usuário não consegue ver é deixado de fora sem aviso. Uma função Read-Only atribuída no objeto vCenter _sem_ propagação gera um inventário vazio e um painel cheio de zeros.

### Instale e inicie o agente

Cada instância do OneUptime fornece o script de instalação e os arquivos do agente da própria versão: os comandos abaixo os baixam de `https://oneuptime.com`, então em uma instância auto-hospedada substitua esse endereço pela sua URL. O script de instalação é salvo primeiro como `install.sh`, para que você possa lê-lo antes de executá-lo.

:::tabs
@tab install.sh
Baixe o script de instalação e execute-o na máquina que vai hospedar o agente:

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

O script pede a sua URL do OneUptime, a chave de ingestão, um nome para o vCenter, o endpoint do vCenter e as credenciais somente leitura (ele lê a senha sem exibi-la), e se o agente de IA pode aplicar correções (se sim, um usuário do vSphere só dele e as VMs que ele nunca deve alterar). Ele instala em `/opt/oneuptime-vmware-agent`, grava um arquivo com permissão `0600` chamado `.env` e inicia o agente com o Docker Compose. Ele coloca cada valor entre aspas para o Docker Compose exatamente como você digitou, então uma senha com `$`, `#`, espaços ou aspas funciona como digitada. Executar o script de novo reutiliza tudo o que está em um `.env` existente em vez de perguntar de novo, e é assim que você [atualiza o agente](#atualizando-o-agente).
@tab Docker Compose
Baixe `docker-compose.yml` e `otel-collector-config.yaml` do seu OneUptime para uma pasta nova:

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

Crie um arquivo `.env` ao lado deles. Ele guarda uma senha, então mantenha-o privado com `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME=oneuptime@vsphere.local
VCENTER_PASSWORD=a-strong-password
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
VMWARE_AGENT_CONTAINER_NAME=oneuptime-vmware-agent
VMWARE_AI_AGENT_CONTAINER_NAME=oneuptime-vmware-ai-agent
```

Uma senha com `$`, `#`, espaços ou aspas vai entre aspas simples (veja [O vCenter recusa o login](#solução-de-problemas)). Inicie o agente:

```bash
docker compose up -d
```
@tab systemd
O agente não precisa de Docker: ele é um binário do OpenTelemetry Collector e um arquivo de configuração. Em uma máquina Linux (x86_64 ou arm64) com systemd 235 ou mais recente (Ubuntu 18.04, Debian 10, RHEL 8 ou mais novos), rode a versão do `otelcol-contrib` que o agente fixa, com o mesmo `otel-collector-config.yaml`, como serviço do systemd. A unidade que o agente traz para isso, [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service), roda o coletor como um usuário descartável sem privilégios, sem capabilities e sem nada em que possa gravar.

Baixe o coletor, a configuração e a unidade, e instale-os em `/opt/oneuptime-vmware-agent`:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
```

As configurações vão em `/opt/oneuptime-vmware-agent/.env`: as mesmas variáveis do `.env` da instalação com Docker. Ele guarda uma senha, então deixe-o legível só pelo root antes de abri-lo:

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

Coloque isto nele:

```bash
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME="oneuptime@vsphere.local"
VCENTER_PASSWORD="a-strong-password"
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
```

O systemd lê este arquivo, não um shell: mantenha o nome de usuário e a senha entre aspas duplas, escrevendo cada `\` como `\\` e cada `"` como `\"` — `DOMAIN\user` vira `"DOMAIN\\user"` —, enquanto `$`, `#`, `'` e espaços entram como estão. Essa é a forma que todas as versões do systemd leem do mesmo jeito; as mais antigas (a do RHEL 8, por exemplo) descartam uma barra invertida mesmo dentro de aspas simples. Depois inicie o agente e faça-o iniciar a cada boot:

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

Esta instalação roda só o coletor: o [agente de IA](#agente-de-ia) só é distribuído como imagem de contêiner. Execute um agente por vCenter: se você estiver saindo da instalação com Docker, execute `docker compose down` lá primeiro, senão cada métrica chega duas vezes.
:::

### Verificar a instalação

Verifique se o agente está rodando e leia os logs do coletor:

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

Instalou com o systemd? Verifique o serviço e o journal dele em vez disso:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Depois que o coletor iniciar, os logs dele devem mostrar esta linha:

```text
Everything is ready. Begin running and processing data.
```

### Encontrar o vCenter no OneUptime

Nada é enviado até a primeira passagem completa pelo inventário terminar, então aguarde um intervalo de coleta (2 minutos por padrão). Depois abra **Produtos → Infraestrutura → VMware → Todos os vCenters**: o vCenter está lá, com seus datacenters, clusters, hosts ESXi, máquinas virtuais, datastores e pools de recursos. A sua página **Topologia** desenha tudo em um único mapa, marcando o que requer atenção: veja [Topologia](/docs/telemetry/topology#abrir-o-mapa-próprio-de-um-recurso). Em **Inventário**, cada VM, host ESXi, cluster e datastore é um item com o nome que o vCenter dá a ele, e sob o nome aparece onde ele fica: o host e o cluster de uma VM, o cluster e o datacenter de um host.
:::

## Variáveis de ambiente

O Docker Compose os lê do `.env` ao lado de `docker-compose.yml`; a instalação com systemd os lê de `/opt/oneuptime-vmware-agent/.env`, e a unidade dela dá os mesmos padrões.

| Variável | Obrigatória | Descrição |
| --- | --- | --- |
| `ONEUPTIME_URL` | Sim | A sua URL do OneUptime, como `https://oneuptime.com` ou a sua instância auto-hospedada. Use `http://` e a porta dela se a instância for só HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Sim | A chave de ingestão de **Configurações do projeto → Telemetria e APM → Chaves de ingestão**. |
| `VMWARE_VCENTER_NAME` | Não | O nome do vCenter no OneUptime, marcado em cada métrica como o atributo de recurso `vmware.vcenter.name`. Mantenha-o estável: mudá-lo depois registra um segundo vCenter. O padrão é `vmware-vcenter`. |
| `VCENTER_ENDPOINT` | Sim | O esquema e o host do vCenter Server ou de um host ESXi autônomo, **sem** `/sdk`, como `https://vcsa.example.com`. |
| `VCENTER_USERNAME` | Sim | O usuário do vSphere com a função Read-Only, como `oneuptime@vsphere.local` (ou `DOMAIN\user` para uma fonte de identidade do Active Directory). |
| `VCENTER_PASSWORD` | Sim | A senha desse usuário. Se ela contiver `$`, `#`, espaços ou aspas, coloque-a entre aspas simples no `.env` da instalação com Docker (o `install.sh` faz isso por você), e entre aspas duplas no da instalação com systemd (veja [Solução de problemas](#solução-de-problemas)). |
| `VCENTER_INSECURE_SKIP_VERIFY` | Não | `true` aceita o certificado autoassinado (VMCA) padrão do vCenter; `false` mantém a verificação TLS ativada. O padrão é `false`. |
| `VCENTER_COLLECTION_INTERVAL` | Não | Com que frequência o inventário inteiro é lido. Aumente para `5m` ou `10m` em vCenters muito grandes. O padrão é `2m`. |
| `VMWARE_AGENT_CONTAINER_NAME` | Não | O nome do contêiner do coletor. O padrão é `oneuptime-vmware-agent`. O agente de um segundo vCenter na mesma máquina precisa de nomes próprios: veja [Monitorar vários vCenters](#monitorar-vários-vcenters). O script de instalação dá aos contêineres de um novo agente o nome da pasta dele, a menos que você os defina, e os mantém quando você executa o script de novo. |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | Não | O nome do contêiner do agente de IA. O padrão é `oneuptime-vmware-ai-agent` e, para um segundo agente, um nome ao lado do nome do coletor dele, como `oneuptime-vmware-ai-agent-vcenter2`. |

As configurações próprias do agente de IA estão em [Agente de IA](#agente-de-ia).

## O que o agente coleta

A cada `VCENTER_COLLECTION_INTERVAL`, o receiver percorre o inventário inteiro do vSphere e envia um recurso do OpenTelemetry por objeto. A identidade de cada objeto fica nos **atributos de recurso** dele — `vcenter.datacenter.name`, `vcenter.cluster.name`, `vcenter.host.name`, `vcenter.vm.name` / `vcenter.vm.id`, `vcenter.datastore.name`, `vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path` — e o agente acrescenta `vmware.vcenter.name`, então o OneUptime arquiva tudo sob o seu vCenter:

| Objeto do vSphere | Identidade (atributos de recurso) | Métricas |
| --- | --- | --- |
| Datacenter | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`, `vcenter.datacenter.host.count`, `vcenter.datacenter.vm.count`, `vcenter.datacenter.datastore.count`, `vcenter.datacenter.disk.space`, `vcenter.datacenter.cpu.limit`, `vcenter.datacenter.memory.limit` |
| Cluster | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`, `vcenter.cluster.cpu.limit`, `vcenter.cluster.memory.effective`, `vcenter.cluster.memory.limit`, `vcenter.cluster.host.count`, `vcenter.cluster.vm.count`, `vcenter.cluster.vm_template.count`, `vcenter.cluster.vsan.*` (vazão, operações, latência, congestionamentos) |
| Host ESXi | + `vcenter.host.name` (e `vcenter.cluster.name` quando o host está em um cluster) | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`, `vcenter.host.memory.usage` / `.utilization` / `.capacity`, `vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`, `vcenter.host.vsan.*`, `vcenter.host.alarm.count` |
| Máquina virtual | + `vcenter.host.name`, `vcenter.vm.name`, `vcenter.vm.id` (UUID da instância); `vcenter.resource_pool.*` ou `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`, `vcenter.vm.disk.utilization`, `vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd`; só VMs ligadas: `vcenter.vm.cpu.usage`, `vcenter.vm.cpu.readiness`, `vcenter.vm.cpu.utilization`, `vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.vm.network.*`, `vcenter.vm.vsan.*` |
| Modelo de VM | `vcenter.vm_template.name`, `vcenter.vm_template.id` | só `vcenter.vm.disk.usage` |
| Datastore | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`, `vcenter.datastore.disk.utilization`, `vcenter.datastore.alarm.count` |
| Pool de recursos | + `vcenter.resource_pool.name`, `vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`, `vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

As métricas de contagem e de capacidade se desdobram por **atributos de ponto de dados**, que são exatamente o que você filtra e agrupa nos critérios de monitor:

| Atributo | Valores | Presente em |
| --- | --- | --- |
| `direction` | `read` / `write` para disco, `transmitted` / `received` para rede | Latência e vazão de disco, vazão de rede e taxas de pacotes |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`, `vcenter.vm.disk.usage`, `vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray` (o status geral do objeto no vSphere) | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`, `vcenter.datastore.alarm.count` |
| `power_state` | Hosts: `on` / `off` / `standby` / `unknown`; VMs: `on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`, `vcenter.cluster.vm.count` |
| `effective` | `true` / `false` (armazenados como strings) | `vcenter.cluster.host.count` |
| `object` | A instância de NIC, disco ou vCPU (como `vmnic0`) | Séries de disco e rede por dispositivo de hosts e VMs |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | Memória: `guest` / `host` / `overhead`, `private` / `shared`; vSAN: `read` / `write` / `unmap` | Séries de memória de pools de recursos, latência e operações do vSAN |

As unidades são as unidades OTLP do próprio receiver, que o OneUptime escala para exibição: `MHz` para uso e capacidade de CPU, `%` para utilização e CPU ready, `MiBy` para a memória de hosts, VMs e pools de recursos, `By` para a memória de clusters e datacenters e todo o espaço em disco, `ms` para a latência de disco de hosts e VMs, e `us` (microssegundos) para a latência do vSAN. Nos critérios de monitor, os atributos de identidade levam um prefixo `resource.` (`resource.vcenter.host.name`, `resource.vmware.vcenter.name`), enquanto os atributos de ponto de dados ficam sem prefixo (`disk_state`, `power_state`, `status`).

O OneUptime também grava as taxas de swap pelas quais avalia cada VM e cada pool de recursos, `oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` e `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`, a partir do que o receiver envia: veja [Memória em swap não é swap em andamento](#memória-em-swap-não-é-swap-em-andamento).

`vcenter.host.memory.capacity`, `vcenter.host.alarm.count` e `vcenter.datastore.alarm.count` vêm desativadas por padrão no upstream; a configuração incluída as ativa. O OneUptime divide pela primeira para a utilização de memória dos hosts, e as outras duas dizem quais hosts e datastores têm um alarme no vCenter: elas chegaram com a versão 0.167.2 do agente, e um agente mais antigo só diz ao OneUptime quantos hosts de um datacenter têm um problema. Um comentário em `otel-collector-config.yaml` lista as outras métricas opcionais (`vcenter.vm.cpu.time`, `vcenter.vm.memory.granted`, `vcenter.host.memory.active`, `vcenter.host.memory.ballooned`, `vcenter.host.memory.granted`, `vcenter.vm.network.broadcast.packet.rate`, `vcenter.vm.network.multicast.packet.rate`): ative qualquer uma delas do mesmo jeito.

### Estado de energia das VMs

O receiver não envia nenhuma métrica de estado de energia de uma VM. Ele envia `vcenter.vm.cpu.*` **só para VMs ligadas**, então o OneUptime deduz o estado a partir do que chegou em cada coleta: uma VM que informou métricas de CPU está **Powered on**; uma que informou só uso de memória e disco fica como **Energia desligada** (ou suspensa: aqui o vSphere não diferencia as duas). Modelos de VM não têm estado de energia. Isso lê **uma coleta inteira de cada vez**, e é por isso que o `sending_queue.batch` incluído no exportador tem um `min_size` grande e, de propósito, `max_size: 0` (sem limite): uma coleta dividida entre duas exportações zeraria as contagens do inventário e "desligaria" VMs. Mantenha as configurações de batch como vêm.

## O vCenter no OneUptime

![A visão geral do vCenter com as contagens de datacenters, clusters, hosts ESXi, máquinas virtuais e datastores ao lado de CPU e memória dos hosts, uso dos datastores e CPU ready das VMs](/docs/static/images/VMwareVCenterOverview.png)

A página **Visão geral** responde primeiro "este vCenter está saudável?". O cabeçalho diz se os dados estão chegando e como o vCenter está: **Íntegro**, **Degradado** enquanto algo precisa de uma olhada, **Não íntegro** enquanto algo precisa de alguém agora, ou **Integridade desconhecida** enquanto o vCenter está desconectado, pois o último relatório dele deixou de ser a verdade. Os chips contam os datacenters, os clusters, os hosts ESXi que o vCenter alcança do total, as VMs ligadas do total, os modelos e os datastores, e todos, exceto os datacenters, abrem a sua lista.

Em seguida vem **Requer atenção**: tudo o que precisa de alguém, o mais urgente primeiro, cada item com o motivo e a um passo da sua página. Um host ESXi que o vCenter não alcança, um datastore mais de 90 % cheio e uma VM cuja memória o host está enviando para swap agora são críticos. Um host mais de 90 % ocupado, um datastore mais de 80 % cheio, uma VM que espera uma CPU livre, da qual o host toma memória de volta, ou que lê de volta memória do swap ou mantém mais de 1 GiB nele, e um cluster com hosts que não são efetivos ou sem a memória para perder um deles precisam de uma olhada. O que o próprio vCenter relata sobre um objeto também aparece: veja [Problemas que o vCenter relata](#problemas-que-o-vcenter-relata). Cada limite é um que o seu projeto pode alterar ou desativar: veja [Regras de integridade](#regras-de-integridade). Quando nada requer atenção, não há cartão.

Abaixo ficam os hosts efetivos, a CPU e a memória dos hosts ponderadas pela capacidade, o datastore mais cheio e o pior tempo de CPU ready de uma VM, com os seus gráficos; **Hosts ESXi**, o estado e a carga de cada host a um passo da sua página; e os maiores consumidores.

### O que o estado de um host diz

O vCenter informa o uso de CPU e memória de um host apenas enquanto o host está conectado e em execução, e um host ESXi em execução sempre usa memória. Um host que não informa uso nenhum está, portanto, parado, e o que o datacenter dele conta (hosts com os quais o vCenter perdeu o contato, hosts desligados e hosts em espera) diz de que forma:

| Status | Quando |
| --- | --- |
| **Conectado** | O vCenter o alcança e ele informa o que usa. Precisa de uma olhada enquanto a CPU ou a memória dele estiver mais de 90 % ocupada ou o vCenter relatar um problema nele. |
| **Não responde** | O vCenter perdeu o contato com ele: travou, perdeu energia ou a rede de gerenciamento, ou foi desconectado. Crítico: as VMs dele mostram **Desconectado** e estão paradas, a menos que o vSphere HA as tenha reiniciado em outro lugar. |
| **Energia desligada** | Alguém o desligou pelo vCenter. Não é um problema por si só. |
| **Em espera** | O vSphere DPM o colocou em espera para economizar energia, e o acorda quando o cluster precisa dele. Não é um problema por si só. |
| **Energia desligada ou em espera** | Não informa uso nenhum, e o datacenter dele tem hosts desligados e outros em espera. |
| **Nenhum uso informado** | Não informa uso nenhum, e o que o datacenter dele conta não diz por quê. Precisa de uma olhada. |
| **Não reportando** | O vCenter não o informa há mais de 15 minutos. |

### Problemas que o vCenter relata

O vCenter dispara alarmes em hosts, VMs, clusters e datastores, e lista problemas de configuração, como SSH deixado ligado ou um cluster que não consegue fazer failover. **Requer atenção** diz o nome do objeto e do problema, a lista dele diz isso abaixo do status do objeto, com os afetados primeiro, e a página do objeto lista todos em **Problemas no vCenter**. O quanto há para dizer depende do que coleta o vCenter:

| Coletado por | O que o OneUptime diz |
| --- | --- |
| Uma sonda, a partir da versão 19.1.0 | Cada problema pelo nome, se é um alarme ou um problema de configuração, crítico ou um aviso, desde quando, e se alguém o confirmou no vCenter |
| O agente VMware, a partir da versão 0.167.2 | Quantos alarmes críticos e de aviso cada host e cada datastore tem; para VMs e clusters, apenas quantos em um datacenter têm um problema crítico |
| Um agente ou uma sonda mais antiga | Quantos hosts, VMs e clusters em um datacenter têm um problema |

Onde o OneUptime não sabe quais são, a lista e a página do objeto dizem como descobrir: atualize o agente, [deixe uma sonda coletar o vCenter](/docs/telemetry/vmware-agentless) ou olhe em _Monitor → Issues and Alarms_ no vSphere Client. A função Read-Only basta para tudo isso.

O que o OneUptime já diz não é dito duas vezes: os alarmes de um host que o vCenter não alcança, os de CPU e memória de um host ocupado e o de uso de um datastore cheio ficam apenas em **Problemas no vCenter**, assim como os avisos de uma VM. O OneUptime só lê os alarmes: confirme-os ou redefina-os no vCenter.

### Memória em swap não é swap em andamento

`vcenter.vm.memory.swapped` é quanto da memória de uma VM está no arquivo de swap do host dela. O ESXi deixa uma página em swap lá até a VM acessá-la de novo, então uma VM pode manter alguns MiB em swap por semanas depois que a pressão de memória que os levou para lá passou. A memória que ficou de antes não é um problema por si só: o host enviando memória para swap agora é.

Quando uma sonda coleta o vCenter, ela lê as taxas de swap do próprio vSphere, `mem.swapoutRate` e `mem.swapinRate`, em média desde a coleta anterior: elas também captam a memória enviada para swap e lida de volta entre dois relatórios. O receiver `vcenter` do agente não envia nenhuma taxa de swap, então, para um vCenter que o agente coleta, o OneUptime calcula a taxa a partir de como a memória em swap de uma VM muda entre dois relatórios. A página de uma VM diz em que sentido a memória dela se move, em **Swap agora**, e de onde veio a taxa: **Medido pelo vSphere** ou **Calculado a partir dos dois últimos relatórios**. Com as regras padrão:

| Memória em swap de uma VM | O que Requer atenção diz |
| --- | --- |
| O host está enviando-a para swap agora | Crítico |
| A VM lê de volta memória do swap mais rápido que 1 MiB/s | Precisa de uma olhada |
| Fica igual, mais de 1 GiB | Precisa de uma olhada, como em swap desde antes |
| Fica igual, 1 GiB ou menos | Nada |

Uma taxa calculada precisa de dois relatórios com menos de 15 minutos de intervalo, então o primeiro relatório de uma VM, ou um depois de uma interrupção, diz apenas quanto está em swap. Um pool de recursos só precisa de uma olhada enquanto a memória dele está sendo enviada para swap; o vSphere não tem uma taxa de swap própria para um pool, então a taxa dele é sempre calculada.

O OneUptime grava a taxa pela qual avalia como métricas próprias, `oneuptime.vmware.vm.memory.swap_out.rate` e `oneuptime.vmware.resource_pool.memory.swap_out.rate` (e os pares `swap_in` delas), seja uma sonda ou o agente quem coleta o vCenter. Os [modelos de alerta](/docs/monitor/vmware-monitor#modelos-de-alerta-prontos) **VM Memory Swapping** e **Resource Pool Memory Swapping** as leem.

### Regras de integridade

Cada limite acima é uma regra que o seu projeto pode alterar: abra **Produtos → Infraestrutura → VMware** e depois **Configurações → Regras de integridade**. As regras valem para cada vCenter do projeto, a menos que ele tenha [regras próprias](#regras-para-um-vcenter-um-cluster-um-host-ou-uma-vm): **Requer atenção**, a página de cada objeto, a coluna Status e as barras das listas, e a Topologia. Os blocos da Visão geral que fazem a média entre hosts ou VMs mantêm limites próprios. Deixe um limite vazio para desativar a regra dele. O que não tem limite é sempre mostrado: um host que o vCenter não alcança, um cluster sem a memória para perder um host e os problemas que o vCenter relata.

| Cartão | Regra | Padrão |
| --- | --- | --- |
| **Hosts ESXi ocupados** | CPU, memória | Um aviso acima de 90 % em cada uma |
| **Datastores cheios** | Espaço usado | Um aviso acima de 80 %, crítico acima de 90 % |
| **Swap das VMs** | Envio para swap agora | Crítico acima de 0 KiB/s: qualquer envio |
| **Swap das VMs** | Leitura de volta da memória em swap | Um aviso acima de 1024 KiB/s |
| **Swap das VMs** | Em swap desde antes, nenhum swap agora | Um aviso acima de 1024 MiB |
| **Ballooning e CPU Ready das VMs** | Memória recuperada por ballooning, CPU ready | Um aviso acima de 0 MiB (qualquer ballooning), acima de 10 % |
| **Swap dos pools de recursos** | Envio para swap agora | Um aviso acima de 0 KiB/s: qualquer envio |

Os padrões são os limites em que os [modelos de alerta](/docs/monitor/vmware-monitor#modelos-de-alerta-prontos) disparam: VM Memory Swapping dispara enquanto o host envia a memória de uma VM para swap, e VM Swapped Memory High com mais de 1 GiB restante no arquivo de swap. Alterar uma regra muda o que as páginas marcam, não os seus monitores, que mantêm os próprios critérios.

**Duração mínima.** Cada cartão pode esperar antes de marcar um objeto: abra **Mais campos** no cartão e defina **Duração mínima (minutos)**. Um objeto só é marcado quando todos os relatórios desse período passaram do limite, então um host ocupado durante um único relatório não é sinalizado como um que esteve ocupado o tempo todo. Com 0, o padrão, só o último relatório conta; a espera mais longa é de 30 minutos. **Requer atenção** diz, para uma regra com duração mínima, desde quando a condição dela se mantém.

#### Regras para um vCenter, um cluster, um host ou uma VM

Em **Substituições**, no fim da mesma página, **Adicionar substituição** dá a um vCenter, cluster, host ESXi ou VM regras próprias: um vCenter de laboratório que nunca deve acionar ninguém, ou um cluster de hosts de processamento em lote feito para trabalhar sob carga alta. Escolha onde elas se aplicam e depois as regras que elas alteram; cada regra diz o que substitui. As regras que uma substituição não contém ficam como estão.

Regra por regra, prevalece a substituição mais específica: a de uma VM sobre a do host dela, a de um host sobre a do cluster dele, a de um cluster sobre a do vCenter dele e a de um vCenter sobre as regras do projeto. As regras de um cluster também avaliam os hosts dele, as VMs desses hosts e os pools de recursos dele, e as regras de um host avaliam as VMs dele; um datastore segue as do vCenter dele. Cada linha de **Substituições** diz a que ela se aplica, em qual vCenter e o que altera. Exclua uma para devolver o objeto às regras mais gerais.

### Hosts ESXi

![A página de hosts listando cada host ESXi com o cluster, o datacenter e a utilização de CPU e memória dele](/docs/static/images/VMwareHosts.png)

A lista **Hosts** dá o estado de cada host, com o motivo pelo qual precisa de uma olhada logo abaixo, e a CPU e a memória dele, em âmbar acima de 90 %. Selecione um host para abrir a página dele. Ela responde ao que a página de um host fora do VMware responde, com o que o vCenter sabe de um hipervisor:

- **Visão geral**: **Requer atenção** para o host e as VMs que ele executa; CPU, memória, a latência do disco mais lento e a taxa de transferência de rede no intervalo de tempo que você escolher, em blocos e gráficos (arraste sobre um gráfico para ampliar); os incidentes e alertas abertos no host; as máquinas virtuais mais ocupadas dele, marcadas as que esperam uma CPU física; os adaptadores de rede físicos e os dispositivos de armazenamento dele, marcados os erros de pacotes e os discos lentos; quais alertas do host estão ativados; e os detalhes do host.
- **Máquinas virtuais**: as VMs e os modelos do host, com status, pool de recursos, CPU ready, CPU e memória.
- **Métricas**: as séries de CPU, memória, rede e disco do host em gráficos, por adaptador de rede e dispositivo de armazenamento, cada um aberto no explorador de métricas.
- **Registros**: o syslog do próprio host, assim que ele o enviar (veja [Enviar o syslog do ESXi](#opcional-enviar-o-syslog-do-esxi)). Até lá, a aba mostra os comandos que apontam este host, ou todo o cluster dele, para o agente. Um vCenter coletado por uma sonda não tem syslog, porque uma sonda não o recebe.

Quando o vCenter para de informar um host, a página diz isso acima das abas, com quando o vCenter o informou pela última vez. Depois de 15 minutos sem informe, o host sai do inventário: a página dele então diz isso e continua mostrando as métricas anteriores.

Os seis alertas do host (um host que não responde, saturação de CPU e de memória, latência de disco alta, erros de pacotes de rede e pacotes descartados) observam, cada um, todos os hosts do vCenter e disparam para cada host que ultrapassa o limite. O cartão **Alertas do host** na página de um host mostra quais estão ativados, e o botão dele abre as **Recomendações** do vCenter com os que faltam já selecionados: crie-os ali, uma vez, para todos os hosts.

### Máquinas virtuais

![A página de máquinas virtuais listando cada VM com o host, o estado de energia, o cluster, o pool de recursos, o CPU ready, a CPU e a memória dela](/docs/static/images/VMwareVirtualMachines.png)

Máquinas virtuais desligadas e modelos também aparecem na lista. O vCenter só informa contadores de CPU de VMs ligadas, então as colunas de CPU delas mostram N/A em vez de um zero enganoso.

A página de uma VM diz o que ela está fazendo (**Em execução**, **Energia desligada**, **Modelo**, ou **Desconectado** enquanto o vCenter não alcança o host dela) e onde ela roda, com o host e o cluster dela a um passo. A **Visão geral** dela tem **Requer atenção** para a VM, a CPU, o CPU ready, a memória e o disco dela, os incidentes e alertas abertos nela, quais dos oito alertas de VM estão ativados, e os detalhes dela, com quanto da memória dela está em swap e se o host a está movendo agora (**Swap agora**). **Métricas** tem os gráficos dela.

### Datastores

![A página de datastores listando cada datastore com a capacidade usada e total e uma barra de utilização](/docs/static/images/VMwareDatastores.png)

A página de um datastore diz o quanto ele está cheio, em vermelho acima de 90 % e em âmbar acima de 80 %, quanto está livre e, enquanto ele cresce, quantos dias faltam até ficar cheio. Ela lista os incidentes e alertas abertos nele, e quais dos seus dois alertas de capacidade estão ativados.

### Clusters

A página de um cluster diz se ele está **Íntegro**, **Degradado** ou **Não íntegro**: quantos dos seus hosts são efetivos, quanto da sua CPU e memória efetivas os seus hosts usam, e se os seus outros hosts poderiam assumir as VMs do seu maior host (**Falha de host**). O **Requer atenção** dele inclui os seus hosts e as VMs deles, as abas **Hosts ESXi** e **Máquinas virtuais** os listam, e **Alertas do cluster** mostra quais dos seus três alertas estão ativados.

Uma página cujos dados não podem ser lidos diz isso, com **Tentar novamente**, e uma lista diz isso na sua tabela, com **Atualizar**.

## Opcional — Enviar o syslog do ESXi

Por padrão, o agente envia só métricas, então a página **Registros** do vCenter fica vazia. Os hosts ESXi (e o próprio vCenter) podem encaminhar o syslog deles para qualquer listener, e o `otel-collector-config.yaml` incluído tem um par de receivers `syslog` comentado (TCP e UDP na porta 5514, RFC 3164: o formato próprio do ESXi), ligado a um pipeline `logs` comentado que marca `vmware.vcenter.name` para os logs chegarem ao seu vCenter.

:::steps
### Ativar os receivers

Descomente os dois receivers `syslog/*` e o pipeline `logs` em `otel-collector-config.yaml`.

### Abrir a porta

Descomente o bloco `ports:` em `docker-compose.yml` para a máquina publicar `5514/tcp` e `5514/udp`, e depois execute `docker compose up -d`. Com o systemd não há porta a publicar, já que o coletor escuta na própria máquina: execute `sudo systemctl restart oneuptime-vmware-agent` em vez disso. Abra a porta no firewall da máquina para a rede de gerenciamento do ESXi.

### Apontar cada host ESXi para o agente

No vSphere Client, selecione o host, abra _Configure → System → Advanced System Settings_, edite `Syslog.global.logHost` e defina-o como `udp://<agent-host>:5514` (ou `tcp://<agent-host>:5514`; separe vários destinos com vírgulas). Depois permita o tráfego de saída em _Configure → System → Firewall → Edit → syslog_. Ou, em cada host, com `esxcli`:

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

Com o PowerCLI, em um cluster inteiro: `Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`.
:::

Um receiver de syslog escuta em um só transporte, e é por isso que TCP e UDP são dois receivers: deixe um comentado se você só precisa do outro. Para syslog com TLS (`ssl://`), termine o TLS na frente do agente; o próprio receiver fala TCP e UDP simples. A imagem padrão do coletor lê o syslog como ele vem: nenhuma imagem personalizada é necessária.

## Marcar o vCenter com rótulos do projeto

Um atributo de recurso que começa com `oneuptime.label.` vira um rótulo do projeto no vCenter: `oneuptime.label.<dimension>=<value>` é o rótulo `<dimension>:<value>`. Adicione os atributos ao processador `resource` em `otel-collector-config.yaml`, ao lado de `vmware.vcenter.name`:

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

O coletor só lê a configuração quando inicia: execute `docker compose restart oneuptime-vmware-agent`, ou `sudo systemctl restart oneuptime-vmware-agent` com o systemd. O vCenter passa então a mostrar os rótulos `team:platform` e `env:production`. Os rótulos são comparados sem diferenciar maiúsculas e minúsculas, então um rótulo `Production` existente é reutilizado em vez de duplicado, e o agente nunca remove um rótulo que alguém adicionou no OneUptime.

## Monitorar vários vCenters

Um agente lê um vCenter. Para monitorar vários a partir da mesma máquina, instale cada agente na própria pasta, com o próprio `.env` e nomes de contêiner próprios, já que dois contêineres não podem compartilhar um nome:

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

O script dá aos contêineres do agente nomes baseados na pasta: `oneuptime-vmware-agent-vcenter2` e `oneuptime-vmware-ai-agent-vcenter2`. Para escolhê-los você mesmo, defina `VMWARE_AGENT_CONTAINER_NAME` e `VMWARE_AI_AGENT_CONTAINER_NAME` ao executá-lo. Ele guarda os nomes no `.env` desse agente, então executar o script de novo para atualizar o agente os mantém, e um agente cujo `container_name` você já editou no `docker-compose.yml` mantém esse nome. Dê a cada pasta um nome próprio: o Docker Compose dá a um projeto o nome apenas da pasta dele, então o script recusa uma pasta com o mesmo nome de outra que já executa um agente em outro lugar. Com o Docker Compose, defina os nomes no `.env` de cada agente em vez disso.

A unidade do systemd supõe `/opt/oneuptime-vmware-agent`: para outra pasta, salve-a com outro nome, como `oneuptime-vmware-agent-vcenter2.service`, e altere o `WorkingDirectory` dela. Passe a pasta ao script de diagnóstico com `-d`.

Se o primeiro agente publica a porta de [syslog](#opcional-enviar-o-syslog-do-esxi), publique a do segundo em outra, como `5515:5514`, e aponte os hosts desse vCenter para ela. A instalação sem Docker não executa nenhum contêiner: ali, um segundo agente é uma segunda unidade, salva com outro nome, cujos `EnvironmentFile` e `ExecStart` indicam a própria pasta dele, e cujo coletor expõe as próprias métricas em outra porta que não `8890`.

## Execute como um serviço do systemd

A instalação com Docker também pode rodar sob o systemd, para iniciar junto com a máquina e reiniciar quando falhar. A unidade dela envolve o Docker Compose e supõe que o agente fica em `/opt/oneuptime-vmware-agent`, onde o script de instalação o coloca:

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

A instalação sem Docker já é um serviço do systemd, com uma unidade própria.

## Atualizando o agente

O agente informa como **Versão do agente** a versão do coletor que os arquivos dele fixam. Quando ela é mais antiga que a versão que esta versão do OneUptime fixa, um sinal de aviso aparece ao lado dela na página **Visão geral** do vCenter. Selecione-o para ver estes comandos. Um agente instalado antes de os arquivos dele informarem uma versão não mostra nenhuma até ser atualizado dessa forma.

O coletor está fixado em `docker-compose.yml` (ou, sem Docker, pela versão que você baixou), e a configuração dele é um arquivo ao lado, então só baixar as imagens não faz o agente avançar:

:::tabs
@tab install.sh
Execute `install.sh` de novo: ele reutiliza todos os valores do seu `.env` atual (nada é perguntado de novo), renova `docker-compose.yml` e `otel-collector-config.yaml` e recria o agente para que o coletor leia a nova configuração. Um agente instalado fora de `/opt/oneuptime-vmware-agent` precisa da pasta dele, `INSTALL_DIR=<folder> bash install.sh`, e mantém os nomes de contêiner dele.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
Na pasta do agente, baixe de novo os dois arquivos (e refaça qualquer alteração que você tenha feito neles), depois baixe as imagens e recrie o agente:

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
Execute os comandos de instalação de novo: eles baixam a versão que este OneUptime fixa com o `otel-collector-config.yaml` e a unidade mais recentes, e deixam o seu `.env` como está (refaça qualquer alteração que você tenha feito na configuração). Depois reinicie o serviço:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl restart oneuptime-vmware-agent
```
:::

## Desinstalando o agente

:::tabs
@tab Docker Compose
```bash
cd /opt/oneuptime-vmware-agent
docker compose down
```
@tab systemd
```bash
sudo systemctl disable --now oneuptime-vmware-agent
sudo rm /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo rm -r /opt/oneuptime-vmware-agent
```
:::

Depois remova a permissão do usuário `oneuptime` no vCenter se não precisar mais dela, e o usuário próprio do agente de IA, se você criou um.

## Agente de IA

O `docker-compose.yml` do agente também executa o **Agente de IA do VMware**, `oneuptime-vmware-ai-agent` (imagem `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Enquanto a OneUptime AI investiga um incidente ou alerta neste vCenter, ela executa por meio dele comandos `govc` somente leitura — `govc vm.info web-01`, `govc events -n 50 /DC/vm/web-01`, `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average` — e, só se você permitir, aplica correções como ligar uma VM de novo. Ele se registra como o vCenter chamado `VMWARE_VCENTER_NAME`, como o coletor, e aparece na página **IA → Agente de IA** do vCenter no OneUptime.

- **As investigações de IA vêm ativadas por padrão.** Assim que o agente se conecta, a OneUptime AI investiga com ele os incidentes e alertas deste vCenter, e a página **Visão geral** do vCenter mostra o status do agente. Para parar, defina `ONEUPTIME_AI_INVESTIGATION=false` onde o agente é executado (**Alterar**, em **O que a IA pode fazer** na página do agente de IA, mostra como), ou deixe o agente de fora.
- **A função do vSphere é o limite rígido.** As investigações entram como o usuário **Read-Only** do coletor (`VCENTER_USERNAME` / `VCENTER_PASSWORD`), que pode ler e nada mais. As correções precisam de um usuário próprio do agente de IA cuja função possa ligar, desligar e reiniciar VMs (`VirtualMachine.Interact.PowerOn`, `PowerOff` e `Reset`), atribuída só nas pastas que a IA pode corrigir e definida como `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`.
- Ele é **somente leitura**, a menos que você defina `ONEUPTIME_AI_ALLOW_WRITES=true`; `ONEUPTIME_AI_WRITE_TARGETS` (nomes de VMs e hosts ou caminhos do inventário) limita o que uma correção pode tocar. Ele nunca altera a VM com o nome do host em `VCENTER_ENDPOINT` — normalmente o appliance do vCenter — e só reconhece o appliance por esse nome: quando `VCENTER_ENDPOINT` é um endereço IP, ou a VM do appliance tem outro nome, coloque essa VM em `ONEUPTIME_AI_PROTECTED_TARGETS`, junto com a VM em que o agente roda. `ONEUPTIME_AI_FIXES`, no mesmo `.env`, diz como as correções rodam — `ask-for-approval` (uma pessoa aprova cada uma), `automatic` ou `bypass-approval` — e a página do agente de IA mostra isso somente leitura ([O que a IA pode fazer, definido pelo agente](/docs/ai/infrastructure-ai-agents#o-que-a-ia-pode-fazer-definido-pelo-agente)).
- Para verificar o certificado do vCenter em vez de pular a verificação, monte a CA dele no contêiner e defina `VCENTER_CA_FILE`; em um vCenter com vários datacenters, defina `GOVC_DATACENTER`.
- Ele roda como UID 1000 sem capabilities e nunca executa operações no convidado, snapshots, `esxcli` nem nada que crie ou destrua uma VM. Exclua o serviço `oneuptime-vmware-ai-agent` do `docker-compose.yml` se você não usa a OneUptime AI.
- A instalação sem Docker não tem agente de IA: ele só é distribuído como imagem de contêiner. Para adicionar um, rode-o com Docker em qualquer máquina que alcance o vCenter — baixe `docker-compose.yml`, grave ao lado um `.env` com as configurações de `/opt/oneuptime-vmware-agent/.env`, entre aspas simples como o Docker Compose exige, e inicie só o agente de IA com `docker compose up -d oneuptime-vmware-ai-agent` (não o coletor, que já está rodando).

O que ele pode executar, como as correções funcionam e como solucionar problemas: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter). O README do agente tem os comandos exatos para a função de correções.

## Solução de problemas

:::details Execute primeiro o script de diagnóstico
O agente vem com um script, [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh), que verifica a cadeia inteira: o runtime de contêineres, se o vCenter responde e aceita as credenciais, o nome do vCenter marcado em cada métrica, o formato do token, as métricas do próprio coletor e se o OneUptime aceita a chave de ingestão. Essa última verificação é a que mais importa. O OneUptime recusa uma chave inválida com `401` (`422` para uma chave desativada ou uma chave de navegador), e o coletor trata os dois como permanentes: ele descarta o lote e registra um único erro `Exporting failed`, fácil de passar despercebido enquanto o contêiner continua saudável. O script consulta `GET <url>/otlp/v1/validate` de dentro da rede do agente para obter direto um `200` (válida) ou `401` (inválida), recorre a `POST /fluentd/v1/logs` em servidores mais antigos, e consulta `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml` do mesmo jeito, então falhas de DNS, firewall e TLS aparecem exatamente como o coletor as encontra.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

Ele termina com um veredito que cita a causa mais provável.
:::

:::details Instalado sem Docker
O script de diagnóstico precisa de Docker. Sem ele, o coletor roda na própria máquina, então verifique a mesma cadeia diretamente: o serviço e o log dele, a API do vCenter no caminho de rede do próprio coletor, se o OneUptime aceita a chave de ingestão (`"valid":true` com `"keyType":"Server"`) e os contadores do próprio coletor, que ele serve em `127.0.0.1:8890` em vez de `8888` para poder rodar ao lado de outro coletor:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

O log se lê como o do contêiner, então as entradas abaixo se aplicam. Um serviço que fica reiniciando registra o porquê: `Failed with result 'resources'` significa que o systemd não consegue ler `/opt/oneuptime-vmware-agent/.env`, e `cannot unmarshal the configuration` ou `requires positive value` significa que um valor nele não é um que o coletor aceita. O systemd lê `.env` com regras próprias, e as versões mais antigas (a do RHEL 8, por exemplo) descartam uma barra invertida mesmo dentro de aspas simples: mantenha o nome de usuário e a senha entre aspas duplas, escrevendo cada `\` como `\\` e cada `"` como `\"`, a única forma que todas as versões leem como foi escrita. Como o coletor confia no repositório de CAs da máquina, você pode manter a verificação TLS ativada: adicione o certificado raiz do vCenter (os arquivos `.0` em `certs/lin/` dentro de `https://<vcenter>/certs/download.zip`) a `/usr/local/share/ca-certificates/` com um nome `.crt` e execute `update-ca-certificates` no Debian e no Ubuntu, ou a `/etc/pki/ca-trust/source/anchors/` e execute `update-ca-trust` no RHEL; depois reinicie o serviço.
:::

:::details Nenhum vCenter aparece no OneUptime
1. Leia os logs do coletor: `docker logs oneuptime-vmware-agent`. Um erro de login (`incorrect user name or password`, `InvalidLogin`) significa credenciais erradas, `x509: certificate signed by unknown authority` significa que a verificação TLS está ativada diante de um certificado autoassinado, `connection refused` ou `no such host` significa um `VCENTER_ENDPOINT` errado, e um `401` na exportação significa uma chave de ingestão inválida.
2. Verifique se o vCenter responde a partir da rede do agente. A imagem do coletor não tem shell nem curl, então pergunte a partir de um contêiner na rede dele: `docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` deve imprimir um documento XML que cite `urn:vim25`.
3. Verifique se `VMWARE_VCENTER_NAME` está definido: o vCenter é encontrado pelo atributo de recurso `vmware.vcenter.name` dele.
4. Aguarde um intervalo de coleta: nada é enviado até a primeira passagem completa pelo inventário terminar.
:::

:::details O vCenter aparece como desconectado
Um vCenter passa a desconectado quando o OneUptime não recebe nada dele por 15 minutos; o OneUptime verifica a cada 5 minutos, e o tempo em que ele mesmo não estava recebendo dados não conta. Verifique se o coletor está rodando, se os logs dele não mostram erros de exportação e se uma coleta termina dentro de `VCENTER_COLLECTION_INTERVAL` (veja a entrada sobre inventários grandes abaixo). O vCenter volta a ficar conectado com os próximos dados. Um vCenter que uma [sonda coleta](/docs/telemetry/vmware-agentless) com menos frequência do que a cada 5 minutos só passa a desconectado quando faltam duas coletas seguidas.
:::

:::details Erros de x509 ou TLS
Appliances do vCenter apresentam um certificado emitido pela própria VMCA, em que nenhuma imagem Docker confia. Ou defina `VCENTER_INSECURE_SKIP_VERIFY=true` (a escolha prática em uma rede de gerenciamento privada), ou substitua o certificado de máquina do vCenter por um de uma CA em que a imagem do coletor confie. **Não** aponte o endpoint para uma URL `http://`: o vCenter serve a API dele só por HTTPS.
:::

:::details O vCenter recusa o login (401 ou InvalidLogin)
Use o principal completo — `oneuptime@vsphere.local`, ou `DOMAIN\user` / `user@domain.example` para uma fonte de identidade do Active Directory — e verifique como a senha está escrita em `.env`. O Docker Compose v2 expande referências `$VAR` em valores sem aspas e entre aspas duplas, e lê um espaço seguido de `#` como o início de um comentário, então uma senha que contenha `$`, `#`, espaços ou aspas precisa ficar entre aspas simples — `VCENTER_PASSWORD='p@ss$word'` —, que é o que o `install.sh` grava. Uma senha que contém ela mesma uma aspa simples vai entre aspas duplas, com cada `$` escrito como `$$` e `"` / `\` escapados com uma barra invertida. Uma conta bloqueada (tentativas demais com falha) também recusa uma senha correta: verifique _Administration → Single Sign On → Users and Groups_.
:::

:::details Os hosts aparecem, mas nenhuma VM, datastore ou cluster (NoPermission)
A função Read-Only foi atribuída no objeto vCenter sem **Propagate to children**, ou em um objeto mais restrito que a raiz do vCenter. Objetos que o usuário não consegue ver são deixados de fora sem aviso. Corrija a permissão no objeto vCenter de nível superior com a propagação ativada; a próxima coleta preenche o inventário.
:::

:::details Todas as VMs aparecem como desligadas
O estado de energia de uma VM é deduzido dos pontos de dados `vcenter.vm.cpu.*` que chegam na mesma coleta que os pontos de dados de memória e disco dela (veja [Estado de energia das VMs](#estado-de-energia-das-vms)). Se você mudou `sending_queue.batch` e definiu um `max_size` diferente de zero, um inventário grande é dividido entre várias exportações e os pontos de dados de CPU chegam em outra requisição que o restante: volte às configurações de batch incluídas.
:::

:::details Um host mostra Não responde ou Nenhum uso informado
O vCenter não informa uso nenhum de CPU nem de memória do host, então ele não está conectado ao vCenter ou não está em execução (veja [O que o estado de um host diz](#o-que-o-estado-de-um-host-diz)). Para **Não responde**, verifique o gerenciamento fora de banda do host (iDRAC, iLO ou BMC) em busca de uma falha de energia ou de hardware, e a rede de gerenciamento dele, e depois se o vSphere HA reiniciou as VMs dele. **Nenhum uso informado** significa que o datacenter dele perdeu o contato com um host e tem outros desligados ou em espera, ou que as contagens dele ainda não chegaram: a visão **Hosts and Clusters** do vCenter diz qual é o caso deste host.
:::

:::details Inventários grandes: coletas lentas, erros de vpxd.stats.maxQueryMetrics
Cada coleta percorre o inventário inteiro e faz uma consulta de desempenho por lote de objetos. Para vCenters com milhares de VMs:

- Aumente `VCENTER_COLLECTION_INTERVAL` para `5m` ou `10m`. Uma coleta que demora mais que o intervalo é pulada, não sobreposta, então um intervalo curto demais só deixa lacunas.
- O receiver pede até `max_query_metrics: 256` entidades por consulta de desempenho. O vCenter limita isso com `vpxd.stats.maxQueryMetrics` (256 por padrão no vCenter 7 e 8). Se um administrador o reduziu, o coletor registra `The maximum number of performance metrics per query exceeded`: reduza `max_query_metrics` em `otel-collector-config.yaml` para igualar, ou aumente a configuração do vCenter em _vCenter → Configure → Advanced Settings_.
- Fique de olho na memória do coletor: o `memory_limiter` incluído permite 512 MiB. Se o log disser que o limitador está descartando dados, aumente `limit_mib` (e dê mais memória ao contêiner).
:::

:::details Monitorar um host ESXi autônomo (sem vCenter)
Aponte `VCENTER_ENDPOINT` para o próprio host (`https://esxi01.example.com`), com um usuário local do ESXi que tenha a função Read-Only. Tudo o que um host sabe é coletado: o host, as VMs, os datastores e os pools de recursos dele. Um host autônomo não tem objeto de datacenter nem de cluster, então essas páginas ficam vazias, e não tem a API REST do vCenter, então o script de diagnóstico informa a verificação de credenciais como inconclusiva (ali a resposta está no log do coletor).
:::

:::details As métricas caem no vCenter errado
O OneUptime registra um vCenter pelo `vmware.vcenter.name` dele, que o agente tira de `VMWARE_VCENTER_NAME`. Mudá-lo depois dos primeiros dados cria um segundo vCenter em vez de renomear o primeiro.
:::

:::details Enviar métricas sem o agente
O vSphere não tem push próprio de OpenTelemetry, então o agente (ou qualquer OpenTelemetry Collector com o receiver `vcenter`) é o caminho de entrada. Se você já roda coletores, adicione o receiver `vcenter` a um deles em vez de rodar este agente: copie o receiver `vcenter` e o processador `resource` do `otel-collector-config.yaml` incluído para a sua própria configuração. O atributo de recurso `vmware.vcenter.name` é o que registra o vCenter no OneUptime, e as remoções de `service.name` / `service.instance.id` evitam que os dados sejam arquivados sob um serviço: mantenha os dois.
:::

## Próximos passos

:::cards
- [Monitor de VMware](/docs/monitor/vmware-monitor): Alertas sobre hosts, VMs, datastores, clusters, datacenters e vSAN.
- [VMware sem agente](/docs/telemetry/vmware-agentless): Deixe uma sonda coletar o vCenter em vez disso.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): O que o agente de IA do VMware pode executar e como as correções funcionam.
- [Coletor OpenTelemetry no host](/docs/telemetry/host-otel-collector): A visão do sistema operacional dentro das VMs, ou da máquina do agente.
:::
