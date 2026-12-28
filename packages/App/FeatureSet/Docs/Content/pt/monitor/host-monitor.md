# Monitor de hosts

Um monitor de host acompanha uma máquina – CPU, memória, discos, carga e processos – e avisa você quando ela está saturada ou enchendo. Ele lê as métricas `system.*` do OpenTelemetry que um OpenTelemetry Collector envia do host, os mesmos dados que o produto **Hosts** mostra, então nada é sondado de fora.

:::cards
- [Criar o monitor](#criar-um-monitor-de-host): Seis passos no painel.
- [Modelos](#modelos-de-alerta-prontos): Onze alertas prontos para um host silencioso ou reiniciado, CPU, memória, swap, disco, inodes, carga, processos, unidades systemd com falha e serviços do Windows parados.
- [Métricas](#métricas-coletadas): As métricas de host com que você pode alertar, e suas unidades.
- [Host ou servidor / VM?](#monitor-de-host-ou-monitor-de-servidor-vm): Qual dos dois monitores de máquinas usar.
- [Vários discos](#hosts-com-vários-discos): Um monitor para todos os discos, um incidente por disco.
:::

## Como funciona

Um OpenTelemetry Collector é executado no host com o receptor `hostmetrics`. A cada 30 segundos, ele lê os números de CPU, memória, disco, rede, carga e processos do host e os envia para o OneUptime via OTLP. Os primeiros dados de um host o registram em **Hosts**.

Um monitor de host está vinculado a um host. A cada minuto, ele executa sua consulta sobre as métricas desse host e compara o resultado com seus critérios.

```mermaid title="De um host ao incidente"
flowchart TB
    subgraph host["Seu host"]
        direction LR
        system["CPU, memória e discos"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"métricas do sistema via OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"primeiros dados"| registered["Host registrado"]
    oneuptime --> monitor["Monitor de host"]
    monitor -->|"a cada minuto"| criteria{"Critérios atendidos?"}
    criteria -->|"sim"| incident["Incidente ou alerta"]
    criteria -->|"não"| online["Monitor online"]
```

### Monitor de host ou monitor de servidor / VM?

O OneUptime tem dois monitores para máquinas. Eles podem rodar no mesmo host.

| | Monitor de host | Monitor de servidor / VM |
| --- | --- | --- |
| **Agente** | Um OpenTelemetry Collector com o receptor `hostmetrics` | O agente de infraestrutura do OneUptime |
| **Dados** | Métricas `system.*` e `process.*` do OpenTelemetry, as mesmas que as páginas de **Hosts** mostram em gráficos | Um relatório de status que o agente envia para o monitor |
| **Critérios** | Limites ou detecção de anomalias sobre qualquer consulta de métricas ou fórmula | Verificações integradas, como uso de CPU, memória e disco |
| **Configuração** | Instalar o coletor; o host se registra sozinho | Criar o monitor e depois passar a chave secreta dele para o agente |

Use o monitor de host quando o host já envia dados do OpenTelemetry, ou quando você quer logs e métricas mais ricas do mesmo coletor. Consulte [Monitor de servidor / VM](/docs/monitor/server-monitor) para o outro.

## Antes de começar

- **Execute um OpenTelemetry Collector no host** com o receptor `hostmetrics`. O caminho mais rápido é [Hosts](/docs/telemetry/hosts): um comando instala o coletor, e o OneUptime o configura. [Coletor OpenTelemetry no host](/docs/telemetry/host-otel-collector) cobre Linux, macOS e Windows, e **Produtos → Infraestrutura → Hosts → Documentação** traz uma configuração pronta.
- **Ative as métricas de utilização.** `system.cpu.utilization`, `system.memory.utilization` e `system.filesystem.utilization` são opcionais no receptor, e os modelos de CPU, memória e sistema de arquivos precisam delas. A configuração do painel as ativa.
- **Verifique se o host está registrado.** Ele aparece em **Produtos → Infraestrutura → Hosts → Todos os hosts**, com o nome do seu `host.name`, assim que chegam os primeiros dados.

## Criar um monitor de host

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**.

### Escolher Host

Em **Tipo de monitor**, clique em **Mais tipos de monitor** e escolha **Host** em **Infraestrutura**. Informe um **Nome** – ele é usado nos títulos de incidentes e alertas – e clique em **Próximo**.

### Escolher a máquina

Em **Host Monitor Configuration**, escolha a máquina em **Host**. Todo host que enviou dados está na lista. Depois da escolha, uma linha abaixo do campo diz se estão chegando dados. **Adicionar host** abre passos de configuração com as suas chaves já preenchidas, que esperam os primeiros dados.

### Escolher o que monitorar

Um monitor novo começa com **Host Stopped Reporting**, em **Sobre o que alertar**. Para vigiar outra coisa:

- **Alterar** – escolha outro [modelo](#modelos-de-alerta-prontos). Ele define a métrica, a agregação, o intervalo de tempo e os limites, e substitui os critérios abaixo pelos dele. Você ainda pode mudar o **Intervalo de tempo**.
- **Custom Metric** (em **Mais campos**) – escolha uma métrica em **Host Metric** e depois defina **Agregação** e **Intervalo de tempo**.
- **Avançado** (em **Mais campos**) – monte você mesmo consultas e fórmulas em **Selecionar Métricas**, por exemplo um filtro em `state` ou um agrupamento por `mountpoint`.

### Revisar os critérios

Abra cada critério em **Critérios** e confira sua **Métrica**, **Agregação**, **Condição** e **Limite**. Um modelo os preenche. Com **Custom Metric** ou **Avançado**, o monitor começa com os [critérios padrão](#critérios-padrão), que só percebem uma métrica que não envia dados, então defina o seu próprio limite.

### Criar o monitor

Clique em **Criar monitor**. O OneUptime abre a página do monitor e o avalia a cada minuto. Os incidentes e alertas que ele gera também aparecem nas páginas **Incidentes** e **Alertas** do host.
:::

> [!TIP]
> Para configurar vários modelos de uma vez, abra o host em **Produtos → Infraestrutura → Hosts** e vá para **Recomendações**. Escolha os modelos que quiser, escolha quem é acionado, e o OneUptime cria um monitor por modelo.

## Configurações do monitor

| Campo | Aba | O que faz |
| --- | --- | --- |
| **Host** | Todas | Obrigatório. Restringe cada consulta ao `resource.host.name` do host. |
| **Host Metric** | Custom Metric | Uma métrica do [catálogo](#métricas-coletadas), agrupada em CPU, memória, disco, rede, carga e processos. |
| **Agregação** | Custom Metric | Como as amostras são combinadas: **Média**, **Máximo**, **Mínimo**, **Soma** ou **Contagem**. Começa na agregação usual da métrica. |
| **Intervalo de tempo** | Todas | A janela móvel que a consulta lê, de **Past 1 Minute** a **Past 365 Days**. Um monitor novo começa em **Past 1 Minute**; os modelos definem a sua. |
| **Selecionar Métricas** | Avançado | O construtor de consultas: **Métrica**, **Agregar por**, **Filtrar por atributos**, **Agrupar por**, além de **Adicionar métrica** e **Adicionar fórmula** para combinar consultas. |

## Modelos de alerta prontos

A lista de **Sobre o que alertar** oferece onze modelos. Cada um monta um monitor completo: uma consulta, um critério que dispara e outro que se recupera. Os limites são pontos de partida que você pode editar.

Um critério só dispara quando a condição vale em todos os minutos da sua janela, e se recupera 10% além do limite para que um valor oscilando na linha não fique mudando de estado.

| Modelo | Gravidade | Monitora | Dispara quando | Recupera quando |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Crítico | `system.memory.usage`, Count, últimos 10 minutos | Nenhum dado durante toda a janela | Os dados voltam a chegar |
| Host Restarted | Aviso | `system.uptime`, Min, últimos 5 minutos | Algum valor está abaixo de 600 (dez minutos) | Todos os valores estão em 660 ou mais |
| High CPU Utilization | Aviso | `system.cpu.utilization` para os estados `user` e `system`, somados e mostrados como porcentagem, últimos 5 minutos | Acima de 80% | Em 72% ou menos |
| High Memory Utilization | Aviso | `system.memory.utilization` para o estado `used`, como porcentagem, últimos 5 minutos | Acima de 85% | Em 76,5% ou menos |
| High Swap Usage | Aviso | `system.paging.usage` para os estados `used` e `free`, usado dividido por usado mais livre, como porcentagem, últimos 5 minutos | Acima de 80% | Em 72% ou menos |
| High Filesystem Usage | Crítico | `system.filesystem.utilization`, Max por `mountpoint` e `device`, como porcentagem, últimos 5 minutos | Acima de 90% | Em 81% ou menos |
| Running Out of Inodes | Crítico | `system.filesystem.inodes.usage` para os estados `used` e `free`, usado dividido por usado mais livre, por `mountpoint` e `device`, como porcentagem, últimos 5 minutos | Acima de 90% | Em 81% ou menos |
| High Load Average (1m) | Aviso | `system.cpu.load_average.1m`, Avg, últimos 5 minutos | Acima de 4 | Em 3,6 ou menos |
| High Process Count | Aviso | `system.processes.count`, Max, últimos 5 minutos | Acima de 2000 | Em 1800 ou menos |
| Systemd Unit Failed | Aviso | `systemd.unit.state` com `systemd.unit.active_state = failed`, Max por `resource.systemd.unit.name`, últimos 5 minutos | Acima de 0 | Em 0 ou menos |
| Windows Service Stopped | Aviso | `windows.service.status` com `startup_mode = auto_start`, Max por `name`, últimos 5 minutos | Diferente de 4 (em execução) | Em 4 |

**Gravidade** é o rótulo que o seletor mostra. O incidente e o alerta que um modelo cria começam com a gravidade de incidente e de alerta mais alta do seu projeto; altere-as nos critérios.

- **Host Stopped Reporting** dispara quando nada chega do host por dez minutos: a máquina está fora do ar ou inacessível, ou o coletor dela parou, perdeu a rota até o OneUptime ou teve o token revogado. Ele se resolve quando os dados voltam. Quando os dados param, os outros modelos não têm nada para comparar e mantêm o último status, então é este que avisa você. Para um host que uma [sonda lê](/docs/telemetry/hosts-agentless) com menos frequência do que a cada 5 minutos, ele dispara quando faltam duas leituras seguidas, e uma verificação entre duas leituras não muda nada.
- **Host Restarted** dispara no primeiro relatório após uma inicialização: o host está ativo há menos de dez minutos. Ele lê `system.uptime` do scraper `system` do coletor, que as configurações padrão do OneUptime ativam, e se resolve sozinho cerca de quinze minutos após a inicialização, quando cada valor da sua janela de cinco minutos chega a pelo menos onze minutos. Um host fora do ar dispara **Host Stopped Reporting** no lugar.
- **CPU** é o tempo ocupado (`user` mais `system`), o mesmo número que a **Visão geral** do host mostra em gráfico. Espera de E/S e steal ficam de fora.
- **Memória** exclui buffers e cache de páginas, então um host ocupado principalmente por cache não o dispara.
- **Swap** é o swap usado dividido por usado mais livre, em todos os dispositivos de swap, como `free` e `swapon` o mostram. Um host sem swap não informa nenhum e nunca dispara.
- **Sistema de arquivos** abre um incidente por montagem. Pseudo sistemas de arquivos somente leitura, como montagens snap `squashfs` ou `devfs` do macOS, estão sempre 100% cheios: as configurações de coletor do OneUptime os deixam de fora do scraper `filesystem` com `exclude_fs_types`, e uma configuração sua precisa do mesmo.
- **Inodes** abre um incidente por montagem, como **Sistema de arquivos**. Quando um sistema de arquivos fica sem inodes, nada mais consegue criar um arquivo nele, por mais espaço livre que haja. Um sistema de arquivos sem tabela de inodes própria, como o btrfs, não informa nenhum e nunca dispara.
- **Média de carga** é um tamanho bruto da fila de execução, não dividido pelo número de núcleos: 4 é saturação em um host de 2 núcleos e rotina em um de 32, então aumente-o em hosts grandes.
- **Contagem de processos** compara o maior estado de processo individual (`running`, `sleeping`, …), não o total do host, então não vai bater com uma listagem de processos. O scraper de processos informa no Linux, macOS e BSD, não no Windows.
- **Systemd Unit Failed** abre um alerta por serviço systemd no estado `failed`, a partir do receiver `systemd` do coletor, que a configuração padrão do OneUptime lê em hosts Linux com systemd. Ele se resolve quando a unidade volta a rodar ou quando `systemctl reset-failed` a limpa.
- **Windows Service Stopped** abre um alerta por serviço com o tipo de inicialização **Automático** que está há cinco minutos sem rodar, a partir do receiver `windows_service` do coletor, que a configuração padrão do OneUptime lê em hosts Windows. Ele se resolve quando o serviço volta a rodar ou passa a **Manual** ou **Desabilitado**. Os serviços que param sozinhos, como atualizadores, ficam de fora: o filtro do monitor em `name` os lista, e você pode acrescentar qualquer outro do qual não queira saber.

## Dispositivos Android

Um host cujo sistema operacional é o Android, como um quiosque ou um terminal de PDV que roda o [agente Android](/docs/telemetry/android-agent), recebe modelos próprios, que leem o que o agente envia, junto com Host Stopped Reporting, Host Restarted e High Memory Utilization. Ele não recebe os modelos sobre o que um dispositivo nunca envia, como swap, inodes, carga ou unidades systemd.

| Modelo | Gravidade | Monitora | Dispara quando | Recupera quando |
| --- | --- | --- | --- | --- |
| Device Unplugged | Aviso | `android.battery.plugged`, Max, últimos 10 minutos | O dispositivo funciona na bateria durante toda a janela | Ele volta a estar ligado na tomada |
| Low Battery | Aviso | `hw.battery.charge`, Min, como porcentagem, últimos 5 minutos | Abaixo de 20% | Em 20% ou mais |
| Device Overheating | Aviso | `android.thermal.status`, Max, últimos 5 minutos | 3 (grave) ou pior | Abaixo de 3 |
| Restart Loop | Crítico | `android.boot.recent_count`, Max, última hora | Algum valor é 3 ou mais | Todos os valores estão abaixo de 3 |
| Storage Nearly Full | Crítico | `system.filesystem.utilization`, Max por `mountpoint`, como porcentagem, últimos 5 minutos | Acima de 90% | Em 90% ou menos |
| Security Patch Out of Date | Aviso | `android.os.security_patch.age`, os dias desde o nível do patch de segurança do dispositivo, Min, última hora | Mais de 90 dias de idade durante toda a janela | Uma leitura de 90 dias ou menos, depois que o dispositivo é atualizado |
| High CPU Utilization | Aviso | `system.cpu.utilization` para o estado `idle`, ocupado como 1 menos ocioso, como porcentagem, últimos 5 minutos | Acima de 80% | Em 80% ou menos |

High CPU Utilization é oferecido quando o dispositivo passa a informar o uso de CPU, o que, no Android 8 e posteriores, exige que o agente seja o proprietário do dispositivo. Um alerta de um dispositivo Android começa com comandos adb para executar primeiro, como `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` ou `adb shell getprop ro.build.version.security_patch`, em vez dos comandos de shell de um servidor.

## Métricas coletadas

A lista **Host Metric** oferece estas métricas. Cada uma traz `resource.host.name`, que é como o monitor restringe suas consultas a um host. Escolhida ali, a CPU conta o estado `user`, o uso de memória e de sistemas de arquivos o estado `used`, e sistemas de arquivos e processos dão uma série por ponto de montagem e por status.

> [!IMPORTANT]
> As métricas de utilização são uma razão de 0 a 1, não uma porcentagem: use `0.8` para 80% em um limite sobre a métrica bruta. Os modelos convertem para porcentagem com uma fórmula, então os limites deles são 80, 85 e 90.

### CPU

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `system.cpu.utilization` | ratio | Parcela do tempo de CPU em cada `state` (`user`, `system`, `idle`, …). Filtre por `state`: uma média de todos os estados nunca atinge um limite útil. |
| `process.cpu.utilization` | ratio | Uso de CPU de cada processo do host. |

### Memória

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `system.memory.utilization` | ratio | Parcela da memória física em cada `state` (`used`, `free`, `cached`, …). Filtre por `state = used` para a memória em uso. |
| `system.memory.usage` | bytes | Uso de memória em bytes. |

### Disco

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `system.filesystem.utilization` | ratio | Parcela da capacidade de cada sistema de arquivos em uso, por `mountpoint` e `device`. |
| `system.filesystem.usage` | bytes | Uso do sistema de arquivos em bytes. |

### Rede

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `system.network.io` | bytes | Bytes recebidos e enviados. Um contador de toda a vida útil. |

### Carga

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `system.cpu.load_average.1m` | count | Média de carga do último minuto. |
| `system.cpu.load_average.5m` | count | Média de carga dos últimos 5 minutos. |
| `system.cpu.load_average.15m` | count | Média de carga dos últimos 15 minutos. |

### Processos

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `system.processes.count` | count | Processos do host, uma série por `status` de processo. |

O construtor de consultas em **Avançado** lista todas as métricas que o host envia, não só estas.

## Critérios de monitoramento

Um critério compara uma das consultas ou fórmulas do monitor com um limite. Os critérios de um monitor de host não têm **Tipo de filtro**: cada regra verifica o valor da métrica, com estes campos.

| Campo | O que faz |
| --- | --- |
| **Métrica** | A consulta ou fórmula a verificar, pelo nome da variável. |
| **Agregação** | Como os valores da janela viram uma única resposta: **Média**, **Soma**, **Valor máximo**, **Valor mínimo**, **Todos os valores** (todos os valores precisam corresponder, na janela inteira) ou **Qualquer valor** (basta um). |
| **Condição** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a**, **Igual a** ou **Diferente de** – ou uma condição de anomalia: **Anomalamente alto**, **Anomalamente baixo** ou **Anômalo**. **Sem dados** corresponde quando a consulta não retornou nada na janela, e **Com dados** quando retornou algo. **Previsão acima de** e **Previsão abaixo de** correspondem quando a tendência da métrica na janela tiver passado do limite ao fim de **Horizonte**. |
| **Limite** | O valor com que comparar. Uma lista de unidades fica ao lado quando a métrica tem unidade. Não aparece em condições de anomalia. |
| **Sensibilidade** | Só condições de anomalia. **Baixo** (4σ), **Médio** (3σ, o padrão) ou **Alto** (2σ). |
| **Janela de linha de base** | Só condições de anomalia. 14 dias (o padrão), 28, 60 ou 90 dias de histórico. |
| **Se não houver dados** | Em **Mais campos**. O que acontece quando a janela não tem amostras: **Ignore** (o padrão), **Treat As Zero** ou **Gatilho**. |

As condições de anomalia comparam cada valor com a mesma hora da semana na linha de base. Elas ficam em um estado "Learning", e não geram nada, até a janela de linha de base ter histórico suficiente. Este monitor filtra suas consultas por atributos, então cada consulta, e cada série de uma consulta agrupada, é comparada com o próprio histórico, até onde suas métricas são mantidas. Se isso for menos de duas semanas, uma soma, uma contagem ou uma consulta sobre um histograma permanece nesse estado para sempre, e todo o resto é comparado com todas as séries da métrica. Um percentil de um histograma sempre permanece nesse estado.

Cada critério também diz o que fazer quando corresponde: mudar o status do monitor, criar um alerta ou declarar um incidente. Os critérios são verificados de cima para baixo, e o primeiro que corresponde decide.

### Critérios padrão

Um monitor que você não cria a partir de um modelo começa com dois critérios:

| Ordem | Critério | Corresponde quando | Então |
| --- | --- | --- | --- |
| 1 | Verificar se _nome do monitor_ está offline | A primeira consulta não tem dados em toda a janela | Marca o monitor como **Offline** e declara o incidente "_nome do monitor_ está offline", que se resolve sozinho quando o monitor se recupera. |
| 2 | Verificar se _nome do monitor_ está online | A primeira consulta tem dados | Marca o monitor como **Operacional**. |

> [!IMPORTANT]
> Um valor de `0` é um dado, então uma métrica que costuma ser zero, como reinícios ou erros, não deixa o monitor offline. Para receber alertas sobre um valor, comece por um modelo ou adicione um critério com um limite. Quando nenhum dado chega e nenhum critério corresponde, o monitor mantém o status e os incidentes abertos continuam abertos: silêncio não é recuperação. O mesmo vale para um recurso que fica em silêncio enquanto outros enviam dados, até que ele volte a enviar, seja arquivado ou complete 24 horas em silêncio. O tempo em que o próprio OneUptime não recebia dados nunca conta como falta de dados: uma verificação cuja janela o inclui espera, como explica [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving).

## Hosts com vários discos

Um monitor de host cobre todos os discos que o host informa. Os modelos High Filesystem Usage e Running Out of Inodes agrupam a consulta por `mountpoint` e `device`, então o monitor verifica cada disco separadamente e abre um incidente por disco: um segundo disco que está enchendo não fica escondido atrás do incidente aberto do primeiro.

| Onde | O que mostra para cada disco |
| --- | --- |
| A página **Métricas** do monitor | Uma linha por disco, com o nome do seu `mountpoint` e `device`. |
| A página **Visão geral** do monitor | **Séries** lista cada disco que a última verificação leu: seu valor mais recente, os critérios que atende e seu incidente ou alerta aberto. |
| **Registros de monitoramento** | A coluna **Observado** conta as séries que cada verificação leu: uma por disco. |
| **Incidentes** e **Alertas** | Um por disco, indicando a montagem e o dispositivo do disco. |
| A tabela **Sistemas de arquivos** do host | Todos os discos que o coletor informa, independentemente do que seus monitores vigiem. |

Cada critério é verificado para cada disco:

- Enquanto o incidente de um disco está aberto, o critério que o abriu não abre outro para esse disco. Outro disco que o atenda abre o seu próprio.
- Um disco que atende a dois critérios sobre a mesma métrica, como um acima de 98% e outro acima de 90%, recebe um só incidente, do primeiro deles na lista. Coloque o mais rigoroso primeiro. Critérios sobre métricas diferentes abrem cada um o seu próprio incidente para o disco.
- O incidente de um disco se resolve quando esse disco deixa de atender ao critério que o abriu, faça o que fizerem os outros discos.
- O monitor tem um único status. Um critério que o muda para outro status, como **Offline**, o define assim que um disco o atende. O critério que traz o monitor de volta ao seu **Status Padrão do Monitor** espera pelos discos que atenderam a um critério assim, e corresponde quando cada um deles o atende, faça o que fizerem os outros discos. Assim, um disco que cai de 96% para 89% mantém o monitor **Offline** até estar em 81% ou abaixo, a margem de recuperação de 10%, embora seu incidente se resolva assim que ele deixa de estar acima de 90%. **Séries** mostra esse disco como **Mantém o status**. Um disco que deixa de ser informado deixa de manter o status.

Para vigiar só alguns discos, abra **Avançado** e, na consulta em **Selecionar Métricas**, adicione em **Filtrar por atributos** um filtro em `mountpoint`: **é um de** para os discos a vigiar, ou **não é nenhum de** para os discos a deixar de fora. Mantenha o campo **Agrupar por** e escreva cada disco como a tabela **Sistemas de arquivos** o mostra, como `C:` ou `/var`. Para deixar de coletar um disco de vez, de modo que ele também saia das páginas do host, defina `include_mount_points` ou `exclude_mount_points` no scraper `filesystem` do coletor ([Métricas do host](/docs/telemetry/host-otel-collector#métricas-do-host)).

## Solução de problemas

:::details O host não aparece na lista Host
Os hosts se registram sozinhos a partir dos dados do coletor, que precisam de um `host.name` e do tipo de sistema operacional do host – os dois vêm do processador `resourcedetection` do coletor. Verifique se o coletor está em execução e se o host aparece em **Produtos → Infraestrutura → Hosts → Todos os hosts**. [Coletor OpenTelemetry no host](/docs/telemetry/host-otel-collector) cobre a configuração.
:::

:::details Um limite de CPU ou de memória nunca dispara
As métricas de utilização são razões que chegam no máximo a `1.0`, então um limite digitado à mão de `80` nunca é cruzado: use `0.8`, ou comece por um modelo, que converte para porcentagem. Filtre também por `state` – `user` e `system` para a CPU, `used` para a memória. Uma média de todos os estados fica perto de 1 dividido pelo número de estados.
:::

:::details Os incidentes disparam para o host errado
O monitor restringe cada consulta a `resource.host.name` igual ao host que você escolheu. Hosts que informam o mesmo `host.name` se fundem em uma única série, então dê a cada host um nome único.
:::

:::details High Filesystem Usage dispara para uma montagem que está sempre cheia
Pseudo sistemas de arquivos somente leitura, como montagens loop snap `squashfs` em `/snap` ou `devfs` do macOS, estão 100% cheios por design e nunca se recuperam. As configurações que o OneUptime executa e fornece os deixam de fora com `exclude_fs_types`; uma configuração sua, ou uma Configuração do coletor criada antes disso, precisa do mesmo: copie-o de [Métricas do host](/docs/telemetry/host-otel-collector#métricas-do-host). Deixe de fora outra montagem sempre cheia, como um `.dmg` montado, com `exclude_mount_points`.
:::

:::details High Filesystem Usage mostra uma só série em um host com vários discos
A consulta não tem **Agrupar por**. Cada verificação então lê só o disco mais cheio, e um único incidente responde por todos os discos: a página **Métricas** do monitor desenha uma linha com o nome da consulta, e a coluna **Observado** em **Registros de monitoramento** conta pontos de dados em vez de séries. Na página **Critérios** do monitor, clique em **Editar critérios**, abra **Avançado** em **Mais campos** e defina o **Agrupar por** da consulta em **Selecionar Métricas** como `mountpoint` e `device`. Escolher o modelo de novo em **Sobre o que alertar** também o define, mas substitui seus critérios pelos do modelo. Na próxima verificação, cada disco acima do limite abre o próprio incidente, e o que estava aberto para o monitor inteiro se resolve se o critério dele resolver incidentes automaticamente.
:::

## Próximos passos

:::cards
- [Hosts sem agente](/docs/telemetry/hosts-agentless): Monitorar hosts Linux, Windows, SNMP ou BMC bare-metal a partir de uma sonda sem agente.
- [Coletor OpenTelemetry no host](/docs/telemetry/host-otel-collector): Instalar e configurar o coletor que este monitor lê.
- [Monitor de servidor / VM](/docs/monitor/server-monitor): O monitor de máquinas para o qual um agente envia relatórios.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alertar com base em qualquer métrica, entre hosts e serviços.
- [Visão geral dos incidentes](/docs/incidents/index): O que acontece depois que um critério declara um incidente.
:::
