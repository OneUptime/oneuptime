# Monitor de servidor / VM

Um monitor de servidor / VM acompanha uma máquina por meio do agente de infraestrutura do OneUptime (`oneuptime-infrastructure-agent`), um pequeno serviço que informa ao OneUptime, a cada 30 segundos, CPU, memória, discos, carga, rede e processos em execução. Esta página mostra como conectar o agente a um monitor de servidor / VM, o que o agente informa e como escrever os critérios que decidem quando o servidor está online ou offline.

> [!IMPORTANT]
> **Criar monitor** não oferece mais **Servidor / VM**. Os monitores de servidor / VM que você já tem continuam funcionando, e tudo nesta página se aplica a eles. Para monitorar um servidor novo, crie um [monitor de host](/docs/monitor/host-monitor): ele alerta com base nas métricas de host que o [coletor OpenTelemetry no host](/docs/telemetry/host-otel-collector) envia.

:::cards
- [Conectar o agente](#conectar-o-agente): Instalar, informar a chave secreta do monitor e iniciar.
- [O que o agente informa](#o-que-o-agente-informa): CPU, memória, discos, carga, rede e processos.
- [Critérios de monitoramento](#critérios-de-monitoramento): Decidir quando o servidor conta como online ou offline.
- [Solução de problemas](#solução-de-problemas): O agente não informa, ou o monitor nunca fica offline.
:::

## Como funciona

O agente é executado como serviço do sistema. A cada 30 segundos, ele coleta um relatório e o envia para a sua URL do OneUptime, assinado com a chave secreta do monitor. O OneUptime armazena os valores como métricas do monitor e verifica o relatório com os critérios do monitor.

O silêncio é verificado separadamente. A cada minuto, o OneUptime reavalia os critérios **Online** de cada monitor de servidor / VM que não informa há 3 minutos ou mais, e um servidor em silêncio por mais tempo do que seus critérios permitem (3 minutos por padrão) conta como offline. Um monitor sem critério **Online** nunca é marcado como offline só porque o agente ficou em silêncio. O que os outros critérios abriram continua aberto enquanto isso: um incidente sobre um disco cheio é resolvido por um relatório posterior, não pelo silêncio. Para esse silêncio só conta o tempo em que o OneUptime estava recebendo: o tempo em que o próprio OneUptime estava reiniciando, sendo atualizado ou colocando a fila em dia não conta, como explica [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving).

```mermaid title="Como um monitor de servidor / VM recebe seus dados"
flowchart TB
    agent["Agente de infraestrutura"] -->|"Relatório a cada 30 segundos"| oneuptime["OneUptime"]
    oneuptime --> criteria{"Critérios atendidos?"}
    sweep["Verificação a cada minuto"] -->|"Sem relatório há 3 minutos"| criteria
    criteria -->|"Sim"| outcome["Mudança de status, alerta ou incidente"]
```

## Antes de começar

- Um monitor de servidor / VM no seu projeto.
- Permissão para editar monitores. A chave secreta, e os comandos de configuração que a contêm, só são mostrados a quem pode editar monitores.
- Acesso root (Linux, macOS) ou de administrador (Windows) no servidor. O agente se instala como serviço do sistema.
- Linux (systemd, OpenRC ou SysV init), FreeBSD (x86-64), macOS ou Windows no servidor, em x86-64 ou ARM64 ([Sistemas suportados](#sistemas-suportados)).
- HTTPS de saída do servidor para a sua URL do OneUptime, diretamente ou por meio de um proxy HTTP.

## Conectar o agente

Os comandos abaixo usam `https://oneuptime.com` e `YOUR_SECRET_KEY`. Os comandos de configuração do próprio monitor já trazem a sua URL do OneUptime e a chave secreta do monitor, então copie-os do monitor sempre que puder.

:::steps
### Abrir os comandos de configuração do monitor

Acesse **Monitores**, abra o monitor de servidor / VM e selecione **Documentação**. Os cartões **Set up your Server Monitor (Linux/Mac)** e **Set up your Server Monitor (Windows)** trazem os comandos deste monitor. Até o agente informar pela primeira vez, a **Visão geral** do monitor também os mostra.

### Instalar o agente

:::tabs
@tab Linux
No Debian e no Ubuntu, adicione o repositório apt do OneUptime e instale o agente a partir dele:

```bash
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://packages.oneuptime.com/gpg.key -o /etc/apt/keyrings/oneuptime.asc
sudo chmod a+r /etc/apt/keyrings/oneuptime.asc
echo "deb [signed-by=/etc/apt/keyrings/oneuptime.asc] https://packages.oneuptime.com/deb stable main" | sudo tee /etc/apt/sources.list.d/oneuptime.list
sudo apt-get update
sudo apt-get install oneuptime-infrastructure-agent
```

No RHEL, Rocky Linux, AlmaLinux, Fedora e Amazon Linux, adicione o repositório yum do OneUptime e instale o agente a partir dele. Use `yum` onde não houver `dnf`, e aceite a chave de assinatura do OneUptime quando for solicitado.

```bash
sudo curl -fsSL https://packages.oneuptime.com/rpm/oneuptime.repo -o /etc/yum.repos.d/oneuptime.repo
sudo dnf install oneuptime-infrastructure-agent
```

Em qualquer outra distribuição, use o script de instalação:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab macOS
Instale o agente com o Homebrew:

```bash
brew install oneuptime/tap/oneuptime-infrastructure-agent
```

Ou use o script de instalação:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab Windows
No **Prompt de Comando** como administrador, instale o agente com o winget:

```shell
winget install --id OneUptime.InfrastructureAgent --exact --scope machine
```

Depois abra o **Prompt de Comando** como administrador de novo, para que `oneuptime-infrastructure-agent` esteja no caminho.

Sem o winget, baixe o agente você mesmo:

1. Baixe o agente da [versão mais recente no GitHub](https://github.com/OneUptime/oneuptime/releases/latest): `oneuptime-infrastructure-agent_windows_amd64.zip` para x64, ou `oneuptime-infrastructure-agent_windows_arm64.zip` para ARM64.
2. Extraia o arquivo ZIP. Ele contém `oneuptime-infrastructure-agent.exe`.
3. Abra o **Prompt de Comando** como administrador na pasta em que você o extraiu.

Para implantar o agente com o Intune, o Configuration Manager ou a Política de Grupo, use `oneuptime-infrastructure-agent-amd64.msi` (ou `oneuptime-infrastructure-agent-arm64.msi`) da mesma versão. Ele instala o agente em `C:\Program Files\OneUptimeInfrastructureAgent`, e um MSI mais novo o atualiza no lugar e o inicia de novo. Um MSI de uma versão anterior não pode ser atualizado: desinstale-o uma vez antes.
:::

Cada forma instala a versão mais recente para o seu sistema operacional e processador (x86-64 ou ARM64). Os repositórios apt e yum contêm os pacotes `.deb` e `.rpm` anexados a cada versão do GitHub, assinados com a chave em `https://packages.oneuptime.com/gpg.key`, e os pacotes colocam o binário em `/usr/bin`. Executado com `sudo`, o script de instalação coloca o binário `oneuptime-infrastructure-agent` em `/usr/local/bin` (em `$HOME/bin` sem `sudo`) e o baixa com `curl` ou `wget`. Em uma instalação auto-hospedada, o script é servido pela sua própria URL do OneUptime.

### Conectá-lo ao monitor

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab Windows
```shell
oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
:::

`configure` salva a chave secreta e a URL no arquivo de configuração do agente e instala o agente como serviço do sistema. As duas flags são obrigatórias. Em uma instalação auto-hospedada, substitua `https://oneuptime.com` pela sua própria URL.

Se o servidor acessa a internet por meio de um proxy, adicione `--proxy-url`:

```bash
sudo oneuptime-infrastructure-agent configure --proxy-url=http://proxy.example.com:8080 --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```

### Iniciar o agente

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent start
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent start
```
@tab Windows
```shell
oneuptime-infrastructure-agent start
```
:::

Ao iniciar, o agente verifica a chave secreta com o OneUptime e envia o primeiro relatório imediatamente. Enquanto não consegue alcançar o OneUptime, ele continua tentando: de novo após 5 segundos, depois com o dobro do tempo a cada vez, até cerca de uma vez por minuto.

### Verificar se ele informa

Execute `sudo oneuptime-infrastructure-agent status` (sem `sudo` no Windows): ele imprime `Service is running`. No OneUptime, a **Visão geral** do monitor deixa de mostrar os comandos de configuração assim que chega o primeiro relatório, e a aba **Métricas** começa a mostrar gráficos do servidor.
:::

## Referência do agente

### Sistemas suportados

O agente roda como serviço no Linux (systemd, OpenRC no Alpine/Gentoo/Artix, ou SysV init), no FreeBSD (`rc.d`), no OpenBSD (`rc.d`/`rcctl` quando compilado a partir do código-fonte), no macOS (`launchd`) e no Windows (serviço do Windows), em x86-64 e ARM64 (x86-64 para os arquivos compactados pré-compilados do FreeBSD). Cada versão também publica pacotes `.apk` para o Alpine Linux, além de `.deb` e `.rpm`. Em qualquer outro sistema (como o Termux/Android ou um contêiner sem um sistema de init), o script de instalação para antes de baixar qualquer coisa, e o `configure` antes de salvar qualquer coisa, e os dois dizem por que o agente não roda ali.

São publicados arquivos compactados pré-compilados para Linux (x86-64 e ARM64, binários musl estáticos, além de `.deb`, `.rpm` e `.apk`), FreeBSD (x86-64), macOS (x86-64 e ARM64) e Windows (x86-64 e ARM64). Os hosts OpenBSD podem compilar o `oneuptime-agent` a partir do código-fonte e gerenciá-lo nativamente com o `rcctl`, enquanto os hosts Termux/Android podem manter o agente da 18.7.0 (que não recebe mais correções): veja [Atualização](/docs/installation/upgrading).

### Comandos

| Comando | O que faz |
| --- | --- |
| `configure --secret-key=<key> --oneuptime-url=<url>` | Salva as configurações e instala o agente como serviço do sistema. Adicione `--proxy-url=<url>` para enviar os relatórios por meio de um proxy. |
| `start` | Inicia o serviço. Ele se recusa a iniciar até que `configure` tenha sido executado. |
| `stop` | Para o serviço. |
| `restart` | Reinicia o serviço. |
| `status` | Informa se o serviço está em execução ou parado. |
| `logs` | Imprime as últimas 100 linhas do log do agente. `-n <lines>` imprime outra quantidade de linhas, e `-f` acompanha as novas. |
| `uninstall` | Remove o serviço e exclui o arquivo de configuração do agente. |
| `help` | Lista os comandos. |

Execute-os com `sudo` no Linux e no macOS, e em um **Prompt de Comando** de administrador no Windows. Para trocar a chave secreta, a URL ou o proxy de um agente já configurado, execute `stop` e `uninstall` e depois `configure` e `start` de novo. Cada comando mostra o que fez, ou por que falhou, e grava o mesmo no log do agente. Se o serviço parar por uma falha, o gerenciador de serviços o inicia de novo; no Linux e no Windows, após dois minutos. Um serviço do Windows criado pelo `configure` de um agente anterior só reinicia depois que você executar `uninstall` e `configure` de novo.

### Arquivos

| Arquivo | Linux e macOS | Windows |
| --- | --- | --- |
| Configuração | `/etc/oneuptime-infrastructure-agent/config.json` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\config.json` |
| Log | `/var/log/oneuptime-infrastructure-agent/oneuptime-infrastructure-agent.log` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\oneuptime-infrastructure-agent.log` |

Quando o agente não consegue gravar nesses diretórios, ele usa `~/.oneuptime-infrastructure-agent/` no lugar. As variáveis de ambiente `ONEUPTIME_AGENT_CONFIG_PATH` e `ONEUPTIME_AGENT_LOG_PATH` definem qualquer um dos caminhos explicitamente.

### Atualizações e remoção

Atualize o agente da mesma forma que você o instalou:

| Instalado com | Atualizar |
| --- | --- |
| apt | `sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent` |
| dnf ou yum | `sudo dnf upgrade oneuptime-infrastructure-agent` |
| Homebrew | `brew upgrade oneuptime-infrastructure-agent` |
| winget | `winget upgrade --id OneUptime.InfrastructureAgent --exact` |
| MSI | Instale o MSI mais novo. |
| Script de instalação | Execute o script de instalação novamente. |

Uma atualização não reinicia o agente em execução, então execute `restart` depois. No Windows, execute `stop` antes de `winget upgrade` e `start` depois: o winget não consegue substituir o programa enquanto o serviço o executa.

Para remover o agente, execute primeiro `uninstall` e depois remova o pacote com a ferramenta com que você o instalou, por exemplo `sudo apt-get remove oneuptime-infrastructure-agent`.

## O que o agente informa

Cada relatório traz o nome do host do servidor e:

| Área | O que é informado |
| --- | --- |
| CPU | Uso em %, número de núcleos, uso por núcleo e tempo gasto em user, system, idle, espera de E/S, steal, nice, IRQ e soft IRQ desde o relatório anterior |
| Memória | Memória total, usada, livre e disponível, buffers e cache, uso em %, e swap total, usado, livre e uso em % |
| Discos | Para cada disco montado, exceto imagens somente leitura (snaps, ISOs) e `/dev`: caminho de montagem, dispositivo, sistema de arquivos, espaço total, usado e livre, uso em % como o `df` calcula, bytes e operações lidos e gravados, e tempo de E/S |
| Carga | Médias de carga de 1, 5 e 15 minutos |
| Rede | Para cada interface: bytes e pacotes enviados e recebidos, erros e descartes de entrada e saída; além das conexões estabelecidas e em escuta |
| Host | Sistema operacional, plataforma e versão, versão e arquitetura do kernel, tempo de atividade, hora de inicialização, virtualização e número de processos |
| Processos | Até 100 processos, os que mais usam CPU e depois memória, e qualquer outro processo que os filtros de processo do monitor nomeiam: nome, PID, comando, CPU em %, memória, status, threads, usuário e hora de início; um processo cuja linha de comando não pode ser lida, como um processo protegido do Windows, sem o comando |

Os valores que o sistema operacional não fornece são omitidos, e um critério sobre um valor que o relatório não tem não é atendido: um valor ausente não é 0. A aba **Métricas** do monitor mostra gráficos de disponibilidade, CPU, memória, uso e E/S de disco, médias de carga, swap, tráfego e erros de rede, conexões, tempo de atividade e número de processos.

No macOS, os volumes de um disco compartilham o espaço livre dele, portanto o uso de cada um, como `/`, é o do disco inteiro. Ali, o `df` conta como usados apenas os arquivos daquele volume.

## Critérios de monitoramento

Os critérios decidem quando o monitor está online, degradado ou offline, e quando ele abre um alerta ou um incidente. Cada filtro de um critério tem um **Tipo de filtro**, uma **Condição do filtro** e, na maioria dos tipos, um valor.

| Tipo de filtro | O que verifica | Condições do filtro |
| --- | --- | --- |
| Online | Se o agente informou recentemente (nos últimos 3 minutos, por padrão) | Verdadeiro, Falso |
| Uso de CPU (em %) | Uso geral da CPU | Maior que, Menor que, Maior ou igual a, Menor ou igual a |
| Uso de memória (em %) | Memória em uso | Igual à CPU |
| Uso de disco (em %) | Uso do disco indicado em **Caminho do disco** | Igual à CPU |
| Uso de swap (em %) | Swap em uso | Igual à CPU |
| Espera de E/S da CPU (em %) | Parcela do tempo de CPU gasta esperando E/S | Igual à CPU |
| Média de carga (1 minuto) | Média de carga do último minuto | Igual à CPU |
| Média de carga (5 minutos) | Média de carga dos últimos 5 minutos | Igual à CPU |
| Média de carga (15 minutos) | Média de carga dos últimos 15 minutos | Igual à CPU |
| Nome do processo do servidor | Se um processo com este nome está em execução (sem diferenciar maiúsculas de minúsculas) | Está em execução, Não está em execução |
| Comando do processo do servidor | Se um processo com exatamente esta linha de comando está em execução (sem diferenciar maiúsculas de minúsculas) | Está em execução, Não está em execução |
| PID do processo do servidor | Se um processo com este PID está em execução | Está em execução, Não está em execução |

**Caminho do disco** aceita um ponto de montagem ou um dispositivo, como `/`, `/mnt/data`, `C:\` ou `/dev/sda1`; quando fica vazio, vale `/`. Informe `*` para verificar cada disco que o agente informa: cada disco que ultrapassa o limite recebe seu próprio alerta, então um segundo disco enchendo não fica escondido atrás do alerta aberto do primeiro. Maiúsculas e minúsculas e uma `/` ou `\` no final não importam, e um dispositivo representa o disco montado a partir dele. Um caminho que não indica nenhum disco informado pelo agente não corresponde. Quando o agente não consegue ler os processos do servidor, o relatório não tem lista de processos e nenhum filtro de processo corresponde, seja ele para um processo em execução ou não.

Um filtro de processo verifica todos os processos do servidor, não só os 100 que um relatório lista. Ao iniciar, e depois a cada 5 minutos, o agente pergunta ao OneUptime pelos nomes, linhas de comando e PIDs que os filtros de processo do monitor nomeiam, e cada relatório acrescenta um processo para cada um deles que encontrar entre os demais. Um filtro adicionado ou alterado desde a última vez que o agente perguntou verifica só os processos que o relatório lista até o agente perguntar de novo: um processo entre eles está em execução, e não se sabe se um processo fora deles está em execução ou não, então nenhuma das duas condições é atendida. Um agente da versão 18.3.0 ou anterior não pergunta, e um processo fora dos 100 que ele lista conta como não estando em execução: atualize-o para que todos os processos sejam verificados.

### Avaliar durante um período de tempo

**Avaliar este critério durante um período de tempo** é uma caixa de seleção separada no formulário de critérios, e não uma condição do filtro. Ela está disponível para **Online** e para todo tipo de filtro numérico. Ative-a para comparar um agregado – escolhido em **Avaliar** (Média, Soma, Valor máximo, Valor mínimo, Percentil, Todos os valores, Qualquer valor, Contagem, Porcentagem, Mudanças de status, Verificação anterior) na janela definida em **No último período de** – em vez do valor da última verificação. Em um filtro **Online**, a janela é o tempo que o agente pode ficar em silêncio antes de o servidor contar como offline.

A opção **Todos os valores** só corresponde quando a janela está de fato coberta por dados. Um monitor recém-criado, ou um cujas verificações deixaram de ser registradas, não tem histórico suficiente para dizer algo sobre os últimos N minutos, então o critério espera em vez de corresponder à única leitura que tem. **Qualquer valor** é a configuração para "me avise assim que uma única verificação ultrapassar o limite" e continua disparando na hora.

**Se não houver dados** controla o que acontece enquanto a janela não consegue sustentar o critério:

| Se não houver dados | Comportamento | Use para |
| --- | --- | --- |
| **Ignore** (padrão) | O critério não corresponde. | Alertas de limite comuns. |
| **Gatilho** | Os dados ausentes são tratados como o problema. | Verificações do tipo heartbeat, em que o silêncio é a própria falha. |
| **Treat As Zero** | A janela é comparada como um único zero. | Contadores, em que "nenhum evento" significa de fato zero. |

> [!TIP]
> CPU e carga têm picos curtos o tempo todo. Avalie-as ao longo de alguns minutos com **Média** ou **Todos os valores** em vez de alertar com base em um único relatório.

### Exemplos de critérios

| Objetivo | Tipo de filtro | Condição do filtro | Valor |
| --- | --- | --- | --- |
| Marcar o servidor como offline quando o agente para de informar | Online | Falso | — |
| Alertar quando o uso de CPU passar de 90% | Uso de CPU (em %) | Maior que | `90` |
| Alertar quando o disco raiz estiver mais de 85% cheio | Uso de disco (em %), **Caminho do disco** `/` | Maior que | `85` |
| Alertar para qualquer disco mais de 85% cheio, um alerta por disco | Uso de disco (em %), **Caminho do disco** `*` | Maior que | `85` |
| Alertar quando o uso de memória passar de 80% | Uso de memória (em %) | Maior que | `80` |
| Alertar quando o nginx parar de executar | Nome do processo do servidor | Não está em execução | `nginx` |

## Solução de problemas

:::details O agente não está informando
- Verifique se o serviço está em execução: `sudo oneuptime-infrastructure-agent status`.
- Leia o log dele: `sudo oneuptime-infrastructure-agent logs -n 50`. Uma linha `Metrics successfully pushed to OneUptime server` significa que o OneUptime verificou a chave secreta e aceitou um relatório. A aba **Métricas** do monitor mostra gráficos do servidor assim que o OneUptime o processa.
- O agente verifica a chave secreta ao iniciar e encerra se o OneUptime a rejeitar, registrando `Secret key is invalid`. Compare a chave com a da página **Configurações** do monitor, em **Redefinir chave secreta do Monitor de servidor**. Enquanto o OneUptime não pode ser alcançado, o agente registra `The secret key could not be verified with OneUptime yet` e tenta de novo.
- Garanta que o servidor consegue acessar a sua URL do OneUptime por HTTPS e que nenhum firewall bloqueia as conexões de saída.
:::

:::details `sudo` diz que o comando não foi encontrado
Os pacotes colocam o agente em `/usr/bin`, que está em todos os caminhos. Executado com `sudo`, o script de instalação o coloca em `/usr/local/bin`, que alguns sistemas, como o RHEL, deixam fora do caminho do sudo: nesses sistemas o script imprime os comandos com o caminho completo do agente, `sudo /usr/local/bin/oneuptime-infrastructure-agent configure ...`. Antes, o script colocava o agente em `$HOME/bin`, que com `sudo` é `/root/bin`: execute um agente instalado nessa época por esse caminho completo, ou instale-o de novo. Para instalar o agente em um diretório do caminho do sistema, passe `-b` ao script:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash -s -- -b /usr/bin
```
:::

:::details `start` diz que a configuração do serviço não foi encontrada
`configure` não foi executado, ou `uninstall` removeu a configuração. Execute `configure` com a chave secreta e a URL e depois `start`.
:::

:::details O monitor nunca fica offline quando o servidor cai
Só um critério **Online** marca como offline um servidor em silêncio. Adicione um com a **Condição do filtro** definida como **Falso** e defina o status do monitor que ele aplica.
:::

:::details Os relatórios não passam pelo proxy
- Verifique a URL e a porta do proxy passadas em `--proxy-url`.
- Garanta que o proxy permite conexões com a sua URL do OneUptime.
- Para trocar o proxy, execute `stop` e `uninstall`, depois `configure` com a nova `--proxy-url`, e `start`.
:::

## Próximos passos

:::cards
- [Monitor de hosts](/docs/monitor/host-monitor): O monitor para usar em servidores novos, baseado nas métricas de host do OpenTelemetry.
- [Coletor OpenTelemetry no host](/docs/telemetry/host-otel-collector): Enviar métricas e logs de host do Linux, macOS e Windows.
- [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating): Colocar detalhes de CPU, memória, disco e processos nos títulos dos incidentes.
:::
