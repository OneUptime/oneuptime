# Docker Compose

Execute uma instância completa e gratuita do OneUptime em um único servidor Linux com o Docker Compose. Esta página leva você de um servidor recém-criado a uma instância em funcionamento e depois trata de HTTPS, do reforço para produção, de backups, de atualizações e da remoção. Para trabalhar no próprio código do OneUptime, veja [Desenvolvimento local](/docs/installation/local-development).

:::cards
- [Instalar o OneUptime](#instalar-o-oneuptime): De um servidor recém-criado à sua primeira conta, em cinco passos.
- [Configurar HTTPS](#configurar-https): Deixe o OneUptime obter um certificado ou coloque seu próprio proxy na frente.
- [Checklist de produção](#checklist-de-produção): O que resolver antes que chegue o tráfego real.
- [Atualizar o OneUptime](#atualizar-o-oneuptime): Passe para a versão mais recente.
:::

## Como funciona

O Docker Compose executa cada parte do OneUptime como um contêiner no seu servidor. Todo o tráfego entra pelo contêiner `ingress`, que o encaminha para o `app`. O app guarda os dados no PostgreSQL e no ClickHouse. Uma sonda incluída executa as verificações dos seus monitores e envia os resultados pelo ingress.

```mermaid title="A implantação com Docker Compose"
flowchart TB
    Users["Usuários<br/>e agentes"]
    Proxy["Seu proxy<br/>reverso,<br/>opcional"]
    Targets["Sites que<br/>você monitora"]
    subgraph Server["Seu servidor"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Armazenamentos de dados"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"sem proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|resultados| Ingress
    Runner -->|tarefas| App
    Probe -->|verificações| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Serviço | Imagem | O que faz |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Recebe todo o tráfego nas portas 80 e 443 e o encaminha para o app. Serve HTTPS quando o OneUptime gerencia o certificado. |
| `app` | `oneuptime/app` | O painel, a API, as páginas de status, a ingestão de telemetria e os workers em segundo plano. |
| `probe-1` | `oneuptime/probe` | Uma sonda global que executa as verificações dos seus monitores. Ela usa a rede do host. |
| `browser-runner` | `oneuptime/browser-runner` | Os navegadores em que a `probe-1` executa monitores sintéticos: Chromium e Firefox. Só a `probe-1` tem acesso a ele. Uma sonda que você mesmo executa precisa de um próprio: veja [Executar monitores sintéticos](/docs/probe/custom-probe#executar-monitores-sintéticos). |
| `global-runner` | `oneuptime/runner` | O Runner global incluído, que executa as etapas JavaScript dos runbooks e as correções de código da OneUptime AI de todos os projetos. |
| `postgres` | `postgres:17` | Configuração e estado: monitores, incidentes, usuários. Armazenados no volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetria: logs, métricas, traces e exceções. Armazenada no volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Um cache que vários servidores OneUptime compartilham. Um único `app` mantém o cache no próprio processo, então este serviço não inicia sozinho: o perfil `ha` em `COMPOSE_PROFILES` o inicia, assim como qualquer perfil da sobreposição de escala. |

Uma nova instalação roda `postgres:17`: `npm start` define `POSTGRES_VERSION=17` no `config.env` antes da primeira inicialização do PostgreSQL. Uma instalação cujo `config.env` não tem `POSTGRES_VERSION` roda `postgres:15` até que `npm run upgrade-postgres` a mova para o PostgreSQL 17 e o volume `postgres-17`, como [Mudar o PostgreSQL para uma versão principal mais nova](#mudar-o-postgresql-para-uma-versão-principal-mais-nova) descreve. O início rápido independente roda `postgres:15`.

Sem o Valkey, o `app` guarda na própria memória o que o Valkey guardaria. Ele grava isso no PostgreSQL quando para, então nada se perde ao reiniciar ou atualizar o OneUptime. Se ele for encerrado à força ou o servidor falhar, todos que ele ia acionar ainda são acionados: só se perdem os últimos segundos de algumas contagens, e quem estava entrando naquele momento começa de novo. Se depois você der um Valkey ao OneUptime, ou voltar a desativá-lo, as contagens vão junto, e o que não pode se perder continua no PostgreSQL.

> [!NOTE]
> Para executar o serviço `valkey`, adicione `ha` a `COMPOSE_PROFILES` e defina `VALKEY_HOST=valkey` no `config.env`. Ele executa o [Valkey](https://valkey.io), o fork com licença BSD do Redis 7.2, configurado pelas configurações `VALKEY_*`. Qualquer servidor que fale o protocolo do Redis funciona: aponte `VALKEY_HOST` para um Redis gerenciado se preferir. Essas configurações se chamavam `REDIS_*` até a 13.0.0; os nomes antigos ainda são lidos, e o contêiner ainda responde ao nome de host `redis`. Um `config.env` antigo não precisa de alterações: quando o `VALKEY_HOST` ou o `REDIS_HOST` dele aponta para o serviço `valkey` e nada o inicia, o `npm start` esvazia essa configuração e avisa.

Para produção em grande escala, ou quando você precisar de alta disponibilidade, use o [chart do Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) no Kubernetes: o Docker Compose executa uma única cópia de cada serviço em um único servidor. Veja [Mover o OneUptime](/docs/installation/move) para levar uma instalação para outro servidor, com os dados e as chaves dela.

## Requisitos

Escolha o tamanho do servidor pelo que você vai executar nele. A telemetria (logs, métricas, traces) é o que determina memória e disco; veja [Dimensionamento e planejamento de capacidade](/docs/installation/sizing) quando conhecer seus volumes.

| | Recomendado | Mínimo para homelab |
| ---------------- | --------------------------------------- | --------------------------- |
| **Memória** | 16 GB | 8 GB |
| **CPU** | 8 núcleos | 4 núcleos |
| **Disco** | 400 GB | 20 GB |
| **Sistema** | Ubuntu 22.04, ou outro Linux baseado em Debian, Ubuntu ou RHEL | O mesmo |
| **Arquitetura** | x86-64 (`amd64`) ou ARM (`arm64`) | A mesma |

O mínimo para homelab serve para uso pessoal e experimental — há quem rode o OneUptime em um Raspberry Pi.

O Docker guarda os bancos de dados do OneUptime na raiz de dados dele, `/var/lib/docker`, no disco do sistema, a menos que você a mova. Quando o disco grande do servidor é outro, veja [Colocar os dados do OneUptime num disco próprio](#colocar-os-dados-do-oneuptime-num-disco-próprio) antes da primeira inicialização.

Você também precisa de:

- **Docker** com o plugin **Docker Compose v2** (o comando `docker compose`).
- **Git**, para baixar o OneUptime.
- **Node.js e npm**, que executam os scripts `npm start` e `npm run update` que envolvem o Docker Compose.
- **Portas 80, 443 e 4317** livres no servidor. A tabela abaixo lista cada porta que o OneUptime usa no host.

| Porta do host | Usada por | Configuração | Para que serve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | O painel, a API, a ingestão de telemetria e a validação do Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS para a sua instância quando o OneUptime gerencia o certificado, e para páginas de status e painéis em domínios personalizados. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP por gRPC sem TLS, dos exportadores do OpenTelemetry e do seu próprio proxy. Deixe a configuração vazia para fechar a porta. Veja [Enviar OTLP por gRPC](#enviar-otlp-por-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permite que o `npm run backup` e o `restore.sh` alcancem o PostgreSQL a partir do próprio servidor. Ela só é publicada em `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | O servidor próprio da sonda. Nada fora do servidor precisa dela. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Onde a `probe-1` entrega a ele as verificações sintéticas, apenas em `127.0.0.1`. Quando outro programa ocupa a porta, o `npm start` avisa: defina aqui uma porta livre. |
| 5140, UDP e TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog dos seus dispositivos de rede. Veja [Eventos de rede](/docs/monitor/network-events). |
| 2055, 4739 e 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX e sFlow dos seus dispositivos de rede. Veja [Tráfego de rede](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | Traps SNMP. Se outro programa do servidor ocupar a porta, defina uma acima de 1024, como `1162`, e envie para ela os traps dos seus dispositivos. Veja [Monitor de dispositivos de rede](/docs/monitor/network-device-monitor). |

`probe-1` usa a rede do host, então escuta syslog, registros de fluxo e traps SNMP em todos os endereços do servidor. Deixe só os seus dispositivos de rede alcançarem essas portas pelo seu firewall. Para fechar um receptor, defina a configuração dele como `false` no `config.env` e execute `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (as três portas de fluxo) ou `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. Uma porta de fluxo definida como `0` fecha só essa porta. A sobreposição de pouca RAM, `docker-compose.low-ram.yml`, mantém desligados o receptor de syslog e o coletor de fluxos.

Essas portas não precisam estar livres. Quando outro programa ocupa uma delas, esse receptor fica desativado e o resto do OneUptime roda. O log da sonda diz qual porta ela não conseguiu abrir, e `npm run doctor` indica a configuração que a muda.

Há também um [vídeo passo a passo](https://youtu.be/j1SWmMW2oL4) da instalação.

## Instalar o OneUptime

Em um servidor novo com Ubuntu, Debian ou uma distribuição baseada em RHEL, um único comando pode executar os passos abaixo por você. Ele instala o Docker, o Git e o Node.js se faltarem, clona o branch release em uma pasta `oneuptime`, pergunta o endereço que as pessoas vão usar e executa `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Ele também pergunta o e-mail e a senha da conta de administrador e o seu servidor de e-mail; você pode pular qualquer um dos dois com Enter. Quando o OneUptime está no ar, ele executa `npm run finish-setup`. Esse comando verifica a conta de administrador, o HTTPS, o e-mail, com um e-mail de teste para o administrador, a sonda e os backups, e espera alguns minutos pelo que chega sozinho, como o certificado do Let's Encrypt. Ele termina com um único resumo que diz o que fazer para cada item que não está pronto. Execute `npm run finish-setup` na pasta `oneuptime` para verificar de novo.

Para instalar sem perguntas, por exemplo a partir do cloud-init, passe as respostas como variáveis de ambiente. Os comentários no início do script de instalação listam todas. Este comando configura o HTTPS com Let's Encrypt, a conta de administrador e o e-mail, e desativa o cadastro:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

Num servidor com systemd, o instalador também faz o Docker iniciar a cada boot (`systemctl enable docker`), para que o OneUptime volte depois de uma reinicialização.

É assim que se executa o OneUptime em produção: o instalador prepara a [instalação completa do repositório](#instalação-completa-do-repositório) abaixo, que `npm run update`, `npm run backup`, `npm run restore` e `npm run doctor` mantêm funcionando. O [início rápido independente](#início-rápido-independente-sem-clonar-sem-nodejs) serve para experimentar o OneUptime.

### Início rápido independente (sem clonar, sem Node.js)

O início rápido executa o OneUptime a partir de um único arquivo, para experimentá-lo: para um servidor do qual você depende, use o instalador acima. O início rápido não tem nenhuma das ferramentas da instalação completa:

- `npm run update`, que adiciona configurações novas, aplica padrões alterados e para antes que uma atualização pule uma versão principal: [Atualizar o início rápido](#atualizar-o-início-rápido) baixa o arquivo de novo no lugar dele.
- `npm run backup` e `npm run restore`, e o que Configuração do servidor no Admin Dashboard mostra dos backups deles: [Fazer backup do início rápido](#fazer-backup-do-início-rápido) faz isso à mão.
- `npm run doctor`, e as verificações que o `npm start` faz antes e depois de iniciar o OneUptime.
- Limites de memória dimensionados para o servidor: com menos de 16 GB de memória, defina-os você mesmo no `.env`, como mostra o cabeçalho do arquivo.
- As sobreposições de pouca RAM e de escala.
- OTLP por gRPC na porta 4317, que a instalação completa abre: o início rápido só a abre enquanto o `.env` define `ONEUPTIME_OTLP_GRPC_PORT`, como mostra o cabeçalho do arquivo.

Se você já tem o Docker com o plugin Compose v2 e quer iniciar o OneUptime sem clonar o repositório nem instalar o Node.js no host, baixe o arquivo independente `compose.quickstart.yml`, com o perfil seccomp da sonda ao lado, e inicie-o nessa pasta:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Na primeira inicialização, `init-secrets` gera segredos aleatórios de 256 bits em volumes persistentes do Docker para que reinicializações os reutilizem automaticamente, e a configuração do ClickHouse já vem embutida no arquivo Compose. O serviço `browser-runner` executa os navegadores dos seus monitores sintéticos isolados como na instalação completa, com o perfil seccomp em `compose.quickstart.seccomp.json`: mantenha-o na mesma pasta, ou a inicialização para antes de mudar qualquer coisa.

Para definir um `HOST` personalizado, HTTPS, portas, e-mail ou seus próprios segredos, coloque um arquivo `.env` padrão ao lado de `compose.quickstart.yml` e execute `docker compose -f compose.quickstart.yml up -d` novamente. Toda configuração que [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) tem para o app, o ingress, a sonda e o runner funciona ali, com o mesmo padrão da instalação completa. Coloque entre aspas simples um valor que tenha um `$` ou um `#`, como `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: sem elas, o Compose lê o `$` como o início de uma variável e o `#` como o início de um comentário.

Depois crie a conta de administrador com o link de cadastro que a aplicação escreve no log dela quando está no ar: só esse link, que contém o token de configuração do servidor, pode criar a primeira conta. Este comando o encontra:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Quando algo não funcionar, execute o doctor do início rápido ao lado de `compose.quickstart.yml`. Ele roda na própria imagem do OneUptime, na rede do início rápido, então não precisa nem do repositório nem do Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Ele verifica se o PostgreSQL e o ClickHouse respondem (e o Valkey, quando o `.env` indica um) e se o app está pronto, pergunta ao OneUptime o que ele vê de si mesmo, como faz o `npm run doctor`, e lista o que está errado, do mais grave ao menos grave, cada item com a sua correção, e depois o que vale saber mas não é um defeito, marcado com •, como quais produtos estão desativados. Ele sai com `1` quando algo marcado com ✗ precisa de correção, e aceita `--json` e `--quiet` como o `npm run doctor`. Ele não vê os próprios contêineres, e diz para executar `docker compose -f compose.quickstart.yml ps` para vê-los, a menos que você lhe dê o socket do Docker, somente leitura, para essa execução:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Executar o início rápido independente no Unraid com o Compose Manager
Instale o Compose Manager (ou Compose Manager Plus) na aba Apps do Unraid e crie pastas persistentes em um compartilhamento `appdata` em SSD ou cache para que o PostgreSQL, o ClickHouse e os segredos gerados fiquem fora de `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

No Unraid, abra Docker, clique em Add Stack e dê à stack o nome `oneuptime`. Cole `https://oneuptime.com/compose.quickstart.yml` na aba Compose e substitua o bloco `volumes:` no final por este: os dados e os segredos vão para essas pastas, e os outros volumes ficam em `docker.img`:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

A stack também precisa de `compose.quickstart.seccomp.json`, o perfil de segurança dos navegadores da sonda, ao lado do seu arquivo Compose: sem ele, nada inicia. Baixe-o para a pasta da stack no terminal do Unraid (esta é a de uma stack chamada `oneuptime`; se você escolheu outro nome ou outra pasta, use essa):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

A WebGUI do Unraid usa as portas 80 e 443, portanto mova o OneUptime para outras portas na aba ENV e defina `HOST` com o endereço e a porta do seu Unraid (ou coloque seu proxy reverso na frente com `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

Em `compose.quickstart.yml`, o `probe-1` acessa o `ingress` pela rede bridge interna `oneuptime`, então mudar as portas do host não desconecta a sonda integrada. Clique em Compose Up e abra `http://192.168.1.50:8080`.
:::

### Instalação completa do repositório

:::steps
### Clone o branch release

O branch `release` contém os arquivos da versão mais recente.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Crie o config.env

Todas as configurações do OneUptime ficam no `config.env`. Comece pelo exemplo:

```bash
cp config.example.env config.env
```

O `config.env` vai guardar todas as senhas e chaves da sua instalação. `npm start` o torna legível e gravável só por você (modo `600`) antes de gravá-las, e avisa sobre um `config.env` que outros usuários do servidor conseguem ler. Veja [Guardar os segredos no seu cofre de segredos](/docs/self-hosted/hardening#guardar-os-segredos-no-seu-cofre-de-segredos).

O `config.example.env` lista as configurações que a maioria das instalações muda. Todas as outras configurações que o servidor do OneUptime lê também funcionam no `config.env`, como `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` para o limite de tentativas de login: `npm start` as passa ao OneUptime, e uma configuração que você não define mantém o seu padrão.

A [Referência de configurações](/docs/self-hosted/settings-reference) lista cada configuração, com o padrão dela e o valor do chart do Helm que a define.

`npm start` avisa sobre um nome no `config.env` que nenhuma parte do OneUptime lê, e indica a configuração que você provavelmente quis dizer:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

É só um aviso: o OneUptime inicia. `npm run doctor` diz o mesmo, com a correção. As sondas e o runner que o Docker Compose inicia usam as suas próprias configurações `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` e `GLOBAL_RUNNER_...`; para dar outra configuração a um deles, acrescente-a ao `environment` desse serviço num `docker-compose.override.yml`.

### Defina o nome de host

Abra o `config.env` e defina `HOST` com o nome de domínio ou o endereço IP que as pessoas vão usar para acessar o OneUptime, sem `http://`. Mantenha `localhost` só para experimentar o OneUptime no seu próprio computador. Um endereço IPv6 vai entre colchetes, como num endereço web, com a porta, se houver, depois deles: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Inicie o OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Antes da primeira inicialização, substitua você mesmo os segredos de exemplo, como mostra [Gere segredos aleatórios](#gere-segredos-aleatórios): só o `npm start` faz isso por você.

Um `docker compose` simples lê `.env`, não `config.env`. Para executá-lo sem `WithConfig.sh`, vincule uma vez um ao outro: `ln -s config.env .env`. Mesmo assim, ele não adiciona a sobreposição de pouca RAM (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), e as variáveis exportadas pelo seu shell têm precedência sobre as de `.env`. Se você depende de uma das duas coisas, use `npm start` ou `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

O `npm start` verifica primeiro o servidor: o Docker, a memória, o espaço em disco, as portas que o OneUptime usa e o `HOST`. Ele para diante de qualquer coisa que impediria o OneUptime de funcionar, e diz o que mudar. Depois dá a cada segredo de exemplo do `config.env` um valor aleatório próprio, inicia o OneUptime e espera cada parte responder. A primeira inicialização leva alguns minutos, enquanto o Docker baixa as imagens e o OneUptime cria os bancos de dados. Ele termina com **OneUptime is up!** e o endereço a abrir.

### Crie a primeira conta

Abra o link de cadastro que `npm start` imprime depois de **OneUptime is up!**, como `http://localhost/accounts/register?setup=...`, e cadastre-se. A primeira conta de uma instância nova passa a ser o administrador mestre dela, que pode abrir o Admin Dashboard em `/admin`. Só um link que contém o token de configuração do servidor, `ONEUPTIME_SETUP_TOKEN` no `config.env`, pode criar essa conta: um cadastro sem ele é recusado, então ninguém que encontre o seu servidor primeiro consegue se tornar o administrador dele. `npm run status-check` imprime o link de novo. Depois que o servidor tem uma conta, o token não é mais usado.

Para criar a conta sem um navegador, defina `ONEUPTIME_FIRST_ADMIN_EMAIL` e `ONEUPTIME_FIRST_ADMIN_PASSWORD` (de 15 a 100 caracteres) no `config.env` antes da primeira inicialização: o OneUptime cria a conta ao iniciar, e depois você pode apagar a senha do `config.env`. O instalador em `https://oneuptime.com/install.sh` pede esses dados.

Qualquer pessoa que consiga acessar a página pode se cadastrar depois de você. Para impedir isso, abra o Admin Dashboard, vá em **Configurações > Autenticação** e desative **Permitir cadastro**. As pessoas que você convidar para um projeto ainda podem criar a conta. Para que o cadastro fique desativado desde a primeira inicialização, defina `DISABLE_SIGNUP=true` no `config.env` antes dela: o OneUptime a lê uma única vez, enquanto o servidor é novo, e o interruptor decide a partir daí.

Depois termine de configurar o servidor em `/admin/setup`, onde e-mail, SMS e chamadas são configurados e testados: veja [Terminar de configurar o servidor](/docs/installation/self-hosting-guide#terminar-de-configurar-o-servidor).
:::

### Gere segredos aleatórios

O `config.example.env` traz cada segredo como um segredo de exemplo, público no GitHub. O `npm start` dá a cada um o seu próprio valor aleatório antes de iniciar qualquer coisa, e cita as configurações que preencheu:

| Configuração | O que ela protege |
| --- | --- |
| `ONEUPTIME_SECRET` | As chamadas entre os próprios serviços do OneUptime. |
| `ENCRYPTION_SECRET` | Os segredos que o OneUptime guarda, como tokens de integrações e senhas SMTP, e os tokens de login que ele emite. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | Os três armazenamentos de dados. |
| `REGISTER_PROBE_KEY` | O registro de sondas na sua instância. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | As sondas globais que o Docker Compose pode executar (`probe-1` é executada por padrão). |
| `GLOBAL_RUNNER_KEY` | O Runner global incluído, que executa as etapas JavaScript e as correções de código com IA de todos os projetos. |
| `ONEUPTIME_SETUP_TOKEN` | A criação da primeira conta de um servidor novo, o administrador dele: só um link de cadastro que o contém pode criá-la. Não é usado depois que o servidor tem uma conta. |

> [!IMPORTANT]
> Mantenha os segredos depois que o OneUptime tiver iniciado. O PostgreSQL só aceita a senha quando cria o banco de dados, e mudar só o `ENCRYPTION_SECRET` depois torna ilegível todo valor criptografado com o anterior: rotacione-o com `npm run rotate-encryption-secret`, que criptografa de novo cada valor guardado com a nova chave. Por isso o `npm start` define `DATABASE_PASSWORD` e `ENCRYPTION_SECRET` só numa instalação nova, antes que o PostgreSQL crie o banco de dados.

Com a Docker CLI, torne o `config.env` só seu e substitua você mesmo os segredos de exemplo antes da primeira inicialização:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

O último comando imprime `0`: não sobrou nenhum segredo de exemplo. O laço usa o GNU `sed`, que todo servidor Linux tem e que mantém o modo do arquivo.

## Configurar HTTPS

O OneUptime serve HTTP simples até você escolher uma de três formas de adicionar HTTPS:

| | Deixar o OneUptime obter um certificado | Usar seu próprio certificado | Usar seu próprio proxy reverso |
| --- | --- | --- | --- |
| **O TLS termina em** | No `ingress` do OneUptime, com um certificado gratuito do Let's Encrypt que ele mesmo renova | No `ingress` do OneUptime, com um certificado que você fornece: da sua própria autoridade certificadora, um curinga ou um que você comprou | No seu proxy: Caddy, Nginx ou um balanceador de carga |
| **Você precisa de** | Um nome de domínio público apontando para o servidor, e as portas 80 e 443 acessíveis pela internet | Um certificado para o seu domínio e a chave privada dele | Um proxy, e um certificado para o seu domínio |
| **Configurações** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Páginas de status em domínios personalizados** | Funcionam sem configuração extra | Certificados gratuitos com `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, ou um que você envia para cada domínio | O seu proxy também precisa servir esses domínios: veja [Domínios personalizados atrás do seu próprio proxy](#domínios-personalizados-atrás-do-seu-próprio-proxy) |

Se você colocar páginas de status ou painéis em domínios personalizados, deixar o OneUptime cuidar do TLS é a configuração mais simples: o ingress pede e serve sozinho os certificados desses domínios.

Com `HTTP_PROTOCOL=https`, o OneUptime monta links HTTPS, mantém os cookies de login no HTTPS e pede aos navegadores que acessem o seu `HOST` só por HTTPS. Um navegador segue isso por um ano, em todas as portas desse nome; então, se um dia o `HOST` tiver que responder de novo por HTTP simples, defina `HSTS_MAX_AGE_SECONDS=0` no `config.env` algum tempo antes: os navegadores esquecem a regra na próxima visita.

### Deixar o OneUptime obter um certificado

:::steps
#### Aponte seu domínio para o servidor

Crie um registro DNS `A` (ou `AAAA` para IPv6) para o seu domínio, com o endereço IP público do servidor como valor. Com um registro `AAAA`, ative também o IPv6 para o OneUptime: veja [Endereços dos visitantes](#endereços-dos-visitantes).

#### Ative a emissão de certificados

Defina estes valores no `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` precisa ser um nome de domínio: o OneUptime não consegue obter um certificado para um endereço IP nem para `localhost`. Com `LETS_ENCRYPT_ACCOUNT_KEY` vazio, o OneUptime cria ele mesmo a chave da sua conta Let's Encrypt e a guarda no seu banco de dados, criptografada com `ENCRYPTION_SECRET`, de modo que um backup do banco de dados também a guarda: o `npm start` não grava nenhuma chave no `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` recebe os avisos de renovação da Let's Encrypt.

#### Reinicie com as novas configurações

```bash
npm start
```

#### Abra sua instância por HTTPS

Abra `https://oneuptime.example.com`. O OneUptime pede o certificado ao iniciar e depois o verifica a cada hora, renovando-o quando faltam menos de 30 dias. Até o primeiro certificado chegar, normalmente em poucos minutos, o ingress serve um certificado autoassinado temporário e o navegador avisa você.
:::

### Pedir certificados a outro servidor ACME, ou por DNS

O OneUptime pede o certificado do `HOST` e os dos domínios personalizados ao Let's Encrypt, que verifica cada nome conectando-se a ele na porta 80 pela internet. Configurações no `config.env` mudam isso:

- **Outro servidor ACME.** `ACME_DIRECTORY_URL` os pede a uma autoridade certificadora sua que fala ACME, como step-ca, HashiCorp Vault ou Active Directory Certificate Services, que um servidor sem acesso à internet consegue alcançar; ou a uma pública que pede um vínculo de conta externa (external account binding), como ZeroSSL ou Sectigo.
- **O nome do `HOST` por DNS (DNS-01).** `ACME_DNS_PROVIDER` prova o nome do `HOST` com o registro TXT `_acme-challenge.<HOST>`, que o OneUptime adiciona pela API do seu provedor de DNS antes da verificação e remove depois dela, de modo que a porta 80 pode ficar fechada para a internet. Funciona com Cloudflare e Amazon Route 53. Os domínios personalizados são nomes dos donos deles, em zonas onde o OneUptime não pode escrever: eles continuam sendo verificados na porta 80.

Defina-as junto com as configurações de [Deixar o OneUptime obter um certificado](#deixar-o-oneuptime-obter-um-certificado) e reinicie com `npm start`. Um `config.env` de antes dessas configurações não tem as linhas delas: o `npm run update` as adiciona.

#### O seu próprio servidor ACME

Com o step-ca, por exemplo, numa rede que a internet não alcança:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

O OneUptime se conecta ao servidor ACME por HTTPS, então precisa confiar no certificado do servidor: coloque a raiz da sua autoridade certificadora no arquivo que `TRUSTED_CA_CERTIFICATES_FILE` indica (veja [Confiar na sua própria autoridade certificadora](#confiar-na-sua-própria-autoridade-certificadora)). Sem ela, o pedido falha e diz isso. O servidor ACME então verifica o nome do `HOST` na porta 80 do servidor, ou por DNS com `ACME_DNS_PROVIDER`. Os navegadores confiam no certificado quando os dispositivos em que rodam confiam na sua autoridade certificadora, e o `npm run doctor` também o verifica com esse arquivo.

Para um servidor ACME que pede um vínculo de conta externa, defina o ID da chave e a chave HMAC que ele mostra, aqui os do ZeroSSL:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

O OneUptime espaça os pedidos para ficar dentro dos limites de taxa do Let's Encrypt só quando pede ao Let's Encrypt. Um certificado que vive menos de 90 dias, como os do step-ca (24 horas, a menos que você mude), é renovado, e avisado pela **Integridade do OneUptime** e pelo `npm run doctor`, na mesma fração da vida dele que um de 90 dias: o do `HOST` é renovado no último terço, 8 horas antes de um certificado de 24 horas expirar.

#### Provar o nome do HOST por DNS

Com o Cloudflare, crie um token de API em **My Profile > API Tokens** com as permissões **Zone > Zone > Read** e **Zone > DNS > Edit** para a zona que contém o `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Com o Amazon Route 53, informe a chave de acesso de um usuário do IAM:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

Numa instância EC2, deixe a chave de acesso vazia para usar em vez disso a função do perfil da instância, e defina o limite de saltos dos metadados da instância como 2, para que os contêineres os alcancem. O usuário ou a função do IAM precisa destas permissões:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

O OneUptime espera até que o Route 53 sirva o registro em todos os servidores de nomes dele antes que o servidor ACME o verifique. Quando um pedido falha, a **Integridade do OneUptime** no Admin Dashboard diz por quê, como o provedor de DNS respondeu: um token ou chave que ele não aceita, uma permissão que falta, ou nenhuma zona que contenha o `HOST`. Um registro que o OneUptime não consegue remover depois de um pedido não causa dano: o log o nomeia, e você pode removê-lo à mão.

### Usar seu próprio certificado

O ingress do OneUptime serve o `HOST` por HTTPS com um certificado que você já tem: um emitido pela sua própria autoridade certificadora, um certificado curinga ou um que você comprou. Nenhum proxy fica na frente, e nada é pedido ao Let's Encrypt.

:::steps
#### Coloque o certificado na pasta certs

Copie o certificado, seguido da cadeia dele, e a chave privada dele para a pasta `certs` da pasta do OneUptime, e deixe a chave acessível só ao dono dela:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Os dois arquivos estão no formato PEM. O arquivo do certificado começa com `-----BEGIN CERTIFICATE-----`: primeiro o certificado do seu domínio, depois os certificados das autoridades que o emitiram, como `fullchain.pem` os guarda. O arquivo da chave começa com `-----BEGIN PRIVATE KEY-----`, ou uma linha parecida, e não tem frase secreta, que o ingress não consegue digitar: `openssl pkey -in key.pem -out key-without-passphrase.pem` a grava sem uma. Um arquivo `.pfx` ou `.p12` dá os dois com `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` e `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. O Git deixa os seus arquivos na pasta `certs` em paz.

#### Indique os arquivos no config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

O certificado precisa cobrir o `HOST`: o nome dele, ou um curinga como `*.example.com`. Os dois caminhos começam com `./certs/`: o Docker Compose monta essa pasta, somente leitura, no ingress, e nenhuma outra pasta deste servidor. Um `config.env` de antes dessas configurações não tem as linhas: o `npm run update` as adiciona.

#### Reinicie com as novas configurações do certificado

```bash
npm start
```

O `npm start` verifica os arquivos primeiro, como faz o ingress. Ele para quando falta um arquivo, quando a chave não é a do certificado, quando o certificado não cobre o `HOST`, expirou ou vem depois da cadeia dele, e quando `PROVISION_SSL=true` pediria além disso outro certificado para o `HOST`. Ele diz o que mudar, e com qual certificado o `HOST` é servido quando nada está errado. O `npm run doctor` diz o mesmo.

#### Abra sua instância e veja o seu certificado

Abra `https://oneuptime.example.com`. O seu navegador mostra o seu certificado.
:::

Para renovar o certificado, copie os arquivos novos por cima dos antigos, com os mesmos nomes. O ingress os lê de novo a cada minuto e serve o novo certificado em um ou dois minutos, sem reiniciar. Ele só serve um par que passa nas verificações dele: um certificado renovado com a chave antiga, por exemplo, não é servido. O ingress então mantém o certificado que tem e diz por quê no log dele, `docker compose logs ingress`.

A **Integridade do OneUptime** no Admin Dashboard avisa 14 dias antes de expirar o certificado com que o `HOST` é servido, e envia e-mail aos administradores do servidor. Ela também diz quando o ingress serve o certificado temporário dele em vez do seu, o que acontece quando ele nunca conseguiu servir o seu, e onde procurar.

O [início rápido independente](#início-rápido-independente-sem-clonar-sem-nodejs) monta do mesmo jeito no seu ingress a pasta `certs` ao lado de `compose.quickstart.yml`: copie os arquivos para lá, coloque as mesmas linhas no `.env` dele e rode `docker compose -f compose.quickstart.yml up -d`. Se a pasta não existir, o Docker a cria quando o início rápido inicia, com root como dono no Linux: crie-a você antes, com `mkdir certs`, para copiar arquivos para ela sem `sudo`. O início rápido não tem `npm start` para verificar os arquivos: quando o ingress dele não os serve, `docker compose -f compose.quickstart.yml logs ingress` diz por quê.

### Usar seu próprio proxy reverso

Estes passos executam o proxy no mesmo servidor que o OneUptime. Se o seu proxy roda em outra máquina, pule o primeiro passo, aponte o proxy para a porta 80 deste servidor e, com o firewall do seu provedor de nuvem, deixe só o proxy alcançar as portas 80 e 443: um visitante que alcança o OneUptime sem passar pelo proxy pode escolher o endereço pelo qual o OneUptime o conta.

:::steps
#### Tire o ingress das portas 80 e 443

O proxy precisa das portas 80 e 443, então mova o ingress para outras portas, publicadas apenas no endereço de loopback `127.0.0.1` deste servidor, para que os visitantes alcancem o OneUptime somente pelo seu proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

A última linha também mantém a porta do OTLP por gRPC no endereço de loopback, onde [o seu proxy consegue alcançá-la](#pelo-seu-próprio-proxy).

A sonda usa a rede do host e alcança o OneUptime por `http://localhost`. O `npm start` a muda para a nova porta do ingress, `http://localhost:8080`, e avisa.

#### Informe ao OneUptime que ele está atrás de um proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` faz os links que o OneUptime monta usarem HTTPS. `TRUSTED_PROXY_HOPS=2` conta o seu proxy e o ingress do OneUptime, para que o OneUptime leia o endereço real do visitante nas allowlists de IP e nos limites de taxa. Some um para cada proxy adicional que acrescente dados ao `X-Forwarded-For`, como uma CDN ou um balanceador de carga.

#### Reinicie o OneUptime nas novas portas

```bash
npm start
```

O `npm start` verifica o OneUptime onde o ingress escuta agora, `127.0.0.1:8080`, e termina com **OneUptime is up!**

Agora só este servidor alcança o ingress. O ingress encaminha as requisições pelo nome de host: só `HOST` e `localhost` alcançam o aplicativo inteiro, e qualquer outro nome, inclusive o endereço `127.0.0.1`, é tratado como domínio de página de status. Por isso o seu proxy repassa `HOST`, o nome que o navegador pediu, a sonda chama `http://localhost:8080`, e a verificação com que o `npm start` termina, assim como o `npm run doctor`, se conecta a `127.0.0.1:8080` com o nome de host `localhost:8080`.

#### Configure o proxy

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
O Caddy obtém e renova o certificado sozinho, redireciona HTTP para HTTPS e repassa conexões WebSocket. Recarregue o Caddy depois de alterar o arquivo, por exemplo com `sudo systemctl reload caddy`.

O `config.env` mantém as configurações dos passos acima: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o Caddy e o ingress. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
Os caminhos dos certificados são onde o Certbot coloca um certificado do Let's Encrypt; use os caminhos do seu próprio certificado se ele vier de outro lugar. Verifique o arquivo e recarregue o Nginx com `sudo nginx -t && sudo systemctl reload nginx`.

No Red Hat Enterprise Linux, em sistemas derivados dele como Rocky Linux e AlmaLinux, e no Fedora, o SELinux não deixa o Nginx se conectar ao OneUptime, e os visitantes recebem **502 Bad Gateway** até você executar `sudo setsebool -P httpd_can_network_connect on`.

O `config.env` mantém as configurações dos passos acima: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o Nginx e o ingress. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Rode o Traefik neste servidor como um serviço, ou num contêiner com `network_mode: host`, para que ele alcance `127.0.0.1:8080`. A configuração estática dele nomeia os entry points, um resolvedor de certificados e um tempo limite de leitura maior, e um arquivo de configuração dinâmica envia o `HOST` para o OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
O Traefik obtém e renova o certificado sozinho, repassa o nome de host, define `X-Forwarded-Proto` e `X-Forwarded-For` no lugar de quaisquer que um visitante envie, e repassa conexões WebSocket e streams MCP. A partir do Traefik 3, ele encerra uma requisição que não leu em 60 segundos, como um upload longo: `readTimeout` lhe dá os 300 segundos do próprio ingress do OneUptime. Ele não limita o corpo das requisições, e o ingress do OneUptime recusa um acima de 50 MB. Reinicie o Traefik depois de mudar a configuração estática dele; ele lê o arquivo dinâmico de novo sozinho.

Labels do Docker no ingress do OneUptime podem tomar o lugar do arquivo dinâmico. Para isso, indique o Docker como provedor na configuração estática no lugar de `file`, e monte `/var/run/docker.sock` no Traefik quando ele rodar num contêiner:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Crie o `docker-compose.override.yml` ao lado do `docker-compose.yml`, ou acrescente isto ao que você já tem; o `npm start` e o `npm run update` o leem:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Depois execute `npm start`. Os entry points, o resolvedor de certificados e o tempo limite de leitura ficam na configuração estática, porque labels não podem defini-los. `7849` é a porta em que o ingress recebe HTTP dentro do contêiner dele.

Com o proxy do Cloudflare também na frente do Traefik, liste os endereços do Cloudflare em `forwardedHeaders.trustedIPs` do entry point, para que o Traefik mantenha o endereço do visitante que o Cloudflare envia, e defina `TRUSTED_PROXY_HOPS=3`: o Cloudflare, o Traefik e o ingress.

O `config.env` mantém as configurações dos passos acima: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o Traefik e o ingress. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
O HAProxy lê o certificado, seguido da cadeia dele, e a chave dele de um único arquivo: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Mantenha a seção `global` de `/etc/haproxy/haproxy.cfg` e coloque estas seções depois dela, no lugar do resto:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` aceita visitantes por IPv6 e IPv4. O HAProxy repassa o nome de host como o navegador o enviou, `option forwardfor` acrescenta o endereço do visitante ao `X-Forwarded-For`, e `timeout tunnel` mantém as conexões WebSocket abertas enquanto estão quietas. Ele não limita o corpo das requisições, e o ingress do OneUptime recusa um acima de 50 MB. Verifique o arquivo e recarregue o HAProxy com `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

O `config.env` mantém as configurações dos passos acima: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o HAProxy e o ingress. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
No Debian e no Ubuntu, ative os módulos de que o site precisa:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
O Apache acrescenta ele mesmo o endereço do visitante ao `X-Forwarded-For`. `upgrade=websocket` precisa do Apache 2.4.47 ou posterior. Os caminhos dos certificados são onde o Certbot coloca um certificado do Let's Encrypt; use os caminhos do seu próprio certificado se ele vier de outro lugar. Ative o site e recarregue o Apache com `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

No Red Hat Enterprise Linux, em sistemas derivados dele como Rocky Linux e AlmaLinux, e no Fedora, o SELinux não deixa o Apache se conectar ao OneUptime, e os visitantes recebem **503 Service Unavailable** até você executar `sudo setsebool -P httpd_can_network_connect on`.

O `config.env` mantém as configurações dos passos acima: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o Apache e o ingress. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
O Cloudflare termina o TLS na borda dele, e o `cloudflared` neste servidor leva cada requisição ao ingress, então nenhuma porta deste servidor precisa estar aberta para a internet. Crie o túnel com `cloudflared tunnel create oneuptime`, que grava o arquivo de credenciais dele, e aponte o `HOST` para ele com `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Depois mova o arquivo de credenciais para `/etc/cloudflared` e envie o `HOST` para o ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Rode o `cloudflared` neste servidor como um serviço, ou num contêiner com `network_mode: host`, para que ele alcance `localhost:8080`, e reinicie-o depois de mudar o arquivo. Num túnel que você gerencia pelo painel do Cloudflare, encaminhe ali o `HOST` para o serviço `http://localhost:8080`.

O Cloudflare repassa o nome de host, envia `X-Forwarded-Proto`, acrescenta o endereço do visitante ao `X-Forwarded-For` e repassa conexões WebSocket. Ele encerra uma requisição com o erro 524 quando o OneUptime leva mais de 100 segundos para respondê-la, enquanto o próprio ingress do OneUptime espera 300 segundos. Ele aceita corpos de requisição de até 100 MB nos planos Free e Pro, mais que os 50 MB que o ingress do OneUptime aceita.

O Cloudflare repassa só os nomes que serve: páginas de status, painéis e formulários nos próprios domínios deles só chegam ao túnel como zonas da sua conta do Cloudflare, cada uma encaminhada ao túnel com uma regra própria acima da última, ou como nomes de host personalizados do Cloudflare for SaaS.

O `config.env` mantém as configurações dos passos acima: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o Cloudflare e o ingress, já que o `cloudflared` não acrescenta nenhum endereço ao `X-Forwarded-For`. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Um Application Load Balancer termina o TLS com um certificado do AWS Certificate Manager e encaminha cada requisição para a porta 80 deste servidor. Como com qualquer proxy em outra máquina, pule o primeiro passo acima: o ingress fica nas portas 80 e 443, e só o grupo de segurança do balanceador de carga pode alcançá-las. Configure o balanceador de carga com:

- Um grupo de destino com o protocolo `HTTP` e a porta `80`, este servidor como destino e verificações de integridade no caminho `/status/live`, que o OneUptime responde qualquer que seja o nome de host.
- Um listener para `HTTPS` na porta 443, com o seu certificado, que encaminha para o grupo de destino, e um para `HTTP` na porta 80 que redireciona para HTTPS.
- Um tempo limite de inatividade de 300 segundos nos atributos do balanceador de carga, no lugar de 60, o mesmo tempo que o próprio ingress do OneUptime espera pelas respostas mais lentas.

O balanceador de carga repassa o nome de host, envia `X-Forwarded-Proto`, acrescenta o endereço do visitante ao `X-Forwarded-For` e repassa conexões WebSocket. Ele não limita o corpo das requisições, e o ingress do OneUptime recusa um acima de 50 MB.

O `config.env` mantém as configurações do passo que diz ao OneUptime que ele está atrás de um proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, que conta o balanceador de carga e o ingress. O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Cada um deles envia `X-Forwarded-Proto`, que diz ao OneUptime que um visitante veio por HTTPS. Qualquer outro proxy também precisa enviá-lo, senão os cookies de login das páginas de status e dos painéis nos seus domínios personalizados não são mantidos no HTTPS.

#### Abra sua instância pelo proxy

Abra `https://oneuptime.example.com`. Você deve ver a página de login do OneUptime, servida com o certificado do seu proxy.
:::

> [!NOTE]
> O OpenTelemetry também chega ao OneUptime pelo seu proxy: por HTTP em `/otlp`, e por gRPC, como explica [Pelo seu próprio proxy](#pelo-seu-próprio-proxy).

### Deixe sondas, agentes e a CLI passarem por um firewall

Um firewall de aplicação web na frente do OneUptime, como o da Cloudflare ou o AWS WAF, pode recusar solicitações que não vêm de um navegador. Os programas do OneUptime informam o próprio nome no cabeçalho `User-Agent` de cada solicitação, então você pode escrever uma regra que os deixe passar:

| Programa | `User-Agent` |
| --- | --- |
| [Sondas](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agentes nos seus [servidores](/docs/monitor/server-monitor), [hosts Docker](/docs/telemetry/docker-host) e [clusters Kubernetes](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| O agente de IA para Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| Os outros [agentes de IA para a infraestrutura](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| A [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| O [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Compare cada nome até a barra: a versão depois dela muda a cada lançamento. Qualquer pessoa pode enviar esses nomes, então faça a regra pular só as verificações de bots e navegadores; o próprio OneUptime verifica a chave de cada programa. OpenTelemetry Collectors e SDKs enviam nomes próprios, e o que uma sonda [repassa para outros sistemas](/docs/probe/incoming-request-ingress) mantém o `User-Agent` de quem enviou.

### Domínios personalizados atrás do seu próprio proxy

Páginas de status, painéis e formulários nos próprios domínios deles também chegam ao OneUptime pelo seu proxy, então o proxy precisa servir cada um desses domínios por HTTPS. Duas configurações fazem isso sem nenhuma mudança no proxy quando alguém adiciona um domínio, e só para um domínio cujo registro CNAME o OneUptime verificou:

| | O Caddy pede os certificados | O HAProxy repassa os domínios ao OneUptime |
| --- | --- | --- |
| **Quem pede o certificado de um domínio** | O Caddy, na primeira vez que alguém abre o domínio | O OneUptime, ao Let's Encrypt, assim que o domínio é verificado |
| **O certificado do HOST** | O do Caddy | O do seu proxy |
| **Configurações** | As dos passos acima | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

O Nginx não faz nenhum dos dois: ele não pede certificados e, enquanto termina o TLS do `HOST`, não consegue também repassar outros nomes inteiros e ainda indicar cada visitante ao OneUptime. Atrás do Nginx, envie um certificado para cada domínio em **Mais campos** dele, ou coloque o Caddy ou o HAProxy na frente do OneUptime.

#### Deixar o Caddy pedir os certificados

Antes de pedir um certificado para um nome que ainda não tem, o Caddy pergunta ao OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` responde `200` para o domínio de uma página de status, um painel ou um formulário cujo registro CNAME o OneUptime verificou, e `404` para qualquer outro nome, para que ninguém consiga fazer o Caddy pedir certificados para nomes próprios. Substitua o Caddyfile dos passos acima por:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Recarregue o Caddy, por exemplo com `sudo systemctl reload caddy`. O `config.env` mantém as configurações dos passos acima, inclusive `TRUSTED_PROXY_HOPS=2`: o Caddy substitui qualquer `X-Forwarded-For` que um visitante envie pelo endereço que ele vê.

A primeira visita a um domínio recém-verificado espera alguns segundos enquanto o Caddy pede o certificado dele. Um domínio verificado no último minuto pode responder `404` até o minuto acabar, já que o OneUptime guarda cada resposta por um minuto. O Caddy repassa cada nome como o navegador o enviou, então o OneUptime serve a página de status, o painel ou o formulário desse domínio.

#### Repassar os domínios ao OneUptime com o HAProxy

Aqui o HAProxy termina o TLS do `HOST` com o próprio certificado e repassa inteiro qualquer outro nome ao ingress do OneUptime, que pede o certificado de cada domínio ao Let's Encrypt e o serve, como faz sem nenhum proxy na frente. Uma conexão repassada inteira não tem um `X-Forwarded-For` ao qual o proxy possa acrescentar o visitante, então o HAProxy indica cada visitante com o protocolo PROXY, em cada conexão que abre com o ingress, inclusive as do `HOST`. O ingress então acrescenta a única entrada de `X-Forwarded-For` que o OneUptime conta, e por isso `TRUSTED_PROXY_HOPS` volta a `1`.

O ingress vê as conexões do HAProxy chegarem do gateway da rede Docker do OneUptime. Imprima o endereço dele:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Coloque-o no `config.env`, no lugar de `172.18.0.1`, ao lado das configurações dos passos acima:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

O HAProxy lê o certificado do `HOST`, seguido da cadeia dele, e a chave dele de um único arquivo: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Verifique o arquivo e recarregue o HAProxy com `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, depois execute `npm start`. Agora o ingress só aceita conexões que começam com o protocolo PROXY nas portas 8080 e 8443, e o `npm start`, o `npm run doctor` e a sonda incluída o alcançam em `127.0.0.1:7848` (veja [Atrás de um balanceador de carga que envia o protocolo PROXY](#atrás-de-um-balanceador-de-carga-que-envia-o-protocolo-proxy)).

O `npm run doctor -- --all` então diz `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Um domínio personalizado passa a ser servido com o próprio certificado do Let's Encrypt em até 15 minutos depois de ser verificado: a coluna Status dele diz quando.

## Enviar OTLP por gRPC

O ingress recebe OTLP por gRPC sem TLS na porta 4317 do servidor, o padrão do OpenTelemetry, onde `ONEUPTIME_OTLP_GRPC_PORT` no `config.env` a publica. Aponte um exportador para `oneuptime.example.com:4317` com o TLS desativado e envie a sua chave de ingestão no cabeçalho `x-oneuptime-token`. Num OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Sem TLS, qualquer pessoa na rede entre o exportador e o OneUptime pode ler a chave de ingestão e a telemetria, então use a porta 4317 numa rede em que você confia. Pela internet, envie gRPC por TLS: para a porta 443 quando o OneUptime serve o próprio endereço por HTTPS, com um certificado do Let's Encrypt (`PROVISION_SSL=true`) ou [o seu próprio](#usar-seu-próprio-certificado) (`SSL_CERTIFICATE_FILE`), ou pelo seu próprio proxy.

### Pelo seu próprio proxy

O seu proxy termina o TLS, então os exportadores enviam para `oneuptime.example.com:443` por TLS, sem `insecure: true`. Configurados como mostra [Usar seu próprio proxy reverso](#usar-seu-próprio-proxy-reverso), Caddy, Traefik, HAProxy e Apache repassam o gRPC junto com todo o resto. Por padrão, o Nginx não repassa trailers, e é neles que o gRPC diz se o OneUptime recebeu a telemetria, então a configuração dele envia o gRPC para a porta 4317, como HTTP/2 sem TLS.

Qualquer outro proxy precisa aceitar HTTP/2 dos exportadores e repassar os trailers, ou então enviar também para a porta 4317 os caminhos que começam com `/opentelemetry.proto.collector.`. Com o proxy em outra máquina, é a porta 4317 deste servidor em vez de `127.0.0.1:4317`: deixe só o proxy alcançá-la.

### Fechar a porta

Deixe a configuração vazia no `config.env` e execute `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

O OTLP por HTTP continua funcionando em `ONEUPTIME_HTTP_PORT`. Um `config.env` de antes desta configuração não tem uma linha para ela, então a porta fica fechada até que `npm run update` acrescente a linha. `NGINX_HTTP2=off` também desativa o gRPC nesta porta.

`npm run doctor` envia à porta uma chamada sem chave, como faria um exportador, e diz se o OneUptime a responde.

## Endereços dos visitantes

O OneUptime conta cada visitante pelo endereço de onde ele se conecta: os limites de login, os outros limites por endereço e as allowlists de IP das páginas de status e dos painéis leem esse endereço. Três configurações precisam de um ajuste para que esse endereço seja o do próprio visitante:

| Configuração | Ajuste |
| --- | --- |
| As pessoas alcançam o OneUptime por IPv6, por exemplo por um registro `AAAA` | IPv6 na rede do OneUptime, no `docker-compose.override.yml` |
| Seu próprio proxy reverso fica na frente do OneUptime | `TRUSTED_PROXY_HOPS=2`, com o ingress publicado em `127.0.0.1` (veja [Usar seu próprio proxy reverso](#usar-seu-próprio-proxy-reverso)) |
| Um balanceador de carga que termina ele mesmo cada conexão fica na frente: o da DigitalOcean, o da Hetzner, um NodeBalancer da Linode, um AWS Classic Load Balancer, o HAProxy | `INGRESS_PROXY_PROTOCOL=true`, com os endereços do balanceador de carga (veja [Atrás de um balanceador de carga que envia o protocolo PROXY](#atrás-de-um-balanceador-de-carga-que-envia-o-protocolo-proxy)) |

Sem IPv6 na rede do OneUptime, o Docker repassa ao OneUptime cada visitante que chega por IPv6 a partir de um endereço próprio, e o OneUptime conta todos eles como um único visitante: as tentativas de login malsucedidas de uma pessoa podem bloquear as outras. Ativar o IPv6 exige o Docker Engine 27 ou mais recente (o `docker version` mostra a sua).

:::steps
### Ative o IPv6

Crie o `docker-compose.override.yml` ao lado do `docker-compose.yml`, ou acrescente isto ao que você já tem; o `npm start` e o `npm run update` o leem:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Reinicie o OneUptime

```bash
npm stop
npm start
```

O OneUptime para e inicia de novo com IPv6 na rede dele. Seus dados são mantidos. O Docker não consegue remover uma rede à qual um contêiner seu ainda está conectado, como um proxy reverso: desconecte-o antes da rede do OneUptime e conecte-o de novo depois. Se o `npm start` parar com `has active endpoints`, desconecte-o e execute de novo o `npm stop` e o `npm start`.

### Verifique a rede

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

O comando mostra `"EnableIPv6": true,`.
:::

### Atrás de um balanceador de carga que envia o protocolo PROXY

Um balanceador de carga que termina ele mesmo cada conexão repassa cada visitante ao OneUptime a partir do próprio endereço, então o OneUptime conta todos eles como um único visitante. A maioria desses balanceadores de carga consegue enviar o protocolo PROXY, que indica o visitante no início de cada conexão: nas configurações do balanceador de carga da DigitalOcean e da Hetzner, é um interruptor chamado **Proxy Protocol**, e num NodeBalancer da Linode, o **Proxy Protocol** da configuração de cada porta.

Ative-o no balanceador de carga e no `config.env` ao mesmo tempo. Com ele ativado, o ingress aceita só as conexões que começam com o protocolo PROXY onde `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` e `ONEUPTIME_OTLP_GRPC_PORT` o publicam, e descarta qualquer outra:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` são os endereços a partir dos quais o balanceador de carga se conecta a este servidor, separados por vírgulas: a faixa da rede privada dele, ou os próprios endereços dele. O OneUptime só toma do protocolo PROXY o endereço do visitante nas conexões vindas deles, e uma conexão vinda de qualquer outro lugar mantém o próprio endereço. Depois execute `npm start`, que para se a opção estiver ativada sem nenhum endereço.

Não deixe nada além do balanceador de carga alcançar essas portas, com o firewall do seu provedor de nuvem: quem as alcança a partir de um endereço em que você confia pode apresentar qualquer endereço como o seu.

As requisições do próprio servidor, das sondas incluídas, da verificação que encerra o `npm start` e do `npm run doctor`, vão para `127.0.0.1:7848`, onde o ingress as aceita sem o protocolo PROXY enquanto ele está ativado; `npm start` aponta as sondas para lá, e avisa. Mantenha `TRUSTED_PROXY_HOPS` como está: um balanceador de carga que envia o protocolo PROXY não acrescenta nenhum `X-Forwarded-For`.

O [início rápido independente](#início-rápido-independente-sem-clonar-sem-nodejs) aceita as duas configurações no `.env` dele. A sonda dele alcança o ingress pelo nome na própria rede do início rápido, então aponte-a também ali para a porta que aceita requisições sem o protocolo PROXY, com `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` no mesmo `.env`: caso contrário, ela aparece como Desconectado e não executa nenhum monitor.

Para desativá-lo, esvazie `INGRESS_PROXY_PROTOCOL` no `config.env`, desative-o no balanceador de carga e execute `npm start`.

Quando várias pessoas entram a partir de um mesmo endereço de rede privada, a página **Integridade do OneUptime** do Admin Dashboard avisa, com o ajuste que muda isso.

## Atrás de um proxy de saída

Quando este servidor só alcança a internet por um proxy, três partes do OneUptime precisam dele. Cada uma o recebe de um lugar próprio:

| O que alcança a internet | Onde o proxy dela é definido |
| --- | --- |
| A aplicação e o Runner global do OneUptime, e o worker, o worker crítico e o gravador de telemetria da sobreposição de escala: provedores de e-mail e SMS, Slack, Microsoft Teams, webhooks, provedores de LLM e Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` e `NO_PROXY` no `config.env` |
| A sonda, para os sites que ela monitora | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` e `GLOBAL_PROBE_1_NO_PROXY` no `config.env` |
| O Docker, ao baixar as imagens do OneUptime | O próprio proxy do daemon do Docker |

Antes de baixar qualquer coisa, `npm start` avisa quando um proxy está definido mas o daemon do Docker não tem nenhum, e quando o seu shell tem um proxy que o `config.env` não indica.

:::steps
### Defina o proxy no config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Um nome de usuário e uma senha vão na URL, codificados com percent-encoding: `http://user:p%40ss@proxy.corp.example:3128` para a senha `p@ss`. Indique o proxy por um endereço que os contêineres alcancem. Dentro de um contêiner, `127.0.0.1` e `localhost` são o próprio contêiner, não este servidor.

Os próprios serviços do OneUptime são sempre alcançados diretamente. `NO_PROXY` indica os outros hosts a alcançar diretamente, separados por vírgulas: um nome, um sufixo como `.corp.example`, ou uma faixa como `10.0.0.0/8`. Um `config.env` de antes destas linhas não as tem: `npm run update` as acrescenta.

### Dê o proxy ao daemon do Docker

No Linux, abra um drop-in para o serviço do Docker:

```bash
sudo systemctl edit docker
```

Acrescente estas linhas e salve:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Reinicie o Docker. Os contêineres do OneUptime param enquanto ele reinicia:

```bash
sudo systemctl restart docker
```

`docker info` agora mostra o proxy como `HTTP Proxy` e `HTTPS Proxy`. No Docker Desktop, defina-o nas próprias configurações do Docker Desktop, em Resources e depois Proxies.

### Inicie o OneUptime com o proxy

```bash
npm start
```

Os contêineres são criados de novo com o proxy. `docker compose restart` não lê o `config.env` de novo.
:::

Para ver o que o servidor usa, abra o pacote de suporte no Admin Dashboard. O `outboundProxy` dele indica o proxy pelo host e pela porta, nunca pelo nome de usuário ou pela senha, e lista os hosts alcançados diretamente, diga o que disser `NO_PROXY`. Veja [Acesso à rede privada](/docs/self-hosted/private-network-access#atrás-de-um-proxy-de-saída) para saber quais conexões usam o proxy.

## Confiar na sua própria autoridade certificadora

O OneUptime confia nas autoridades certificadoras públicas. Um servidor cujo certificado foi assinado pela sua própria autoridade certificadora é recusado até que o OneUptime também confie nessa autoridade: um relay SMTP, um provedor de SSO, um webhook, um site que você monitora, ou um proxy que inspeciona o TLS. Uma única configuração faz cada parte do OneUptime confiar nela.

:::steps
### Coloque os certificados no servidor

Copie o certificado da sua autoridade certificadora para a pasta `certs` da pasta do OneUptime, e deixe que todos os usuários do servidor o leiam:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

O arquivo está no formato PEM: ele começa com `-----BEGIN CERTIFICATE-----`. Para confiar em várias autoridades, coloque os certificados delas um depois do outro no arquivo. Um certificado no formato DER se converte com `openssl x509 -inform der -in ca.crt -out ca.pem`. O Git não mexe nos seus arquivos da pasta `certs`.

### Indique o arquivo no config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Um caminho que não começa com `/` é lido a partir da pasta do OneUptime. Um `config.env` de antes desta configuração não tem a linha: `npm run update` a acrescenta.

### Inicie o OneUptime com a sua autoridade certificadora

```bash
npm start
```

`npm start` verifica o arquivo primeiro. Ele para quando o arquivo está ausente ou não contém nenhum certificado, e diz em quantas autoridades certificadoras o OneUptime confia.
:::

O Docker Compose monta o arquivo, somente leitura, na aplicação, no ingress, nas sondas e no Runner global, e no worker, no worker crítico e no gravador de telemetria da sobreposição de escala. Cada um deles confia nele além das autoridades certificadoras públicas: para e-mail, login único, webhooks, provedores de LLM, Let's Encrypt ou [seu próprio servidor ACME](#pedir-certificados-a-outro-servidor-acme-ou-por-dns), e cada monitor. Ao iniciar, as sondas também o entregam aos navegadores dos monitores sintéticos. O [início rápido independente](#início-rápido-independente-sem-clonar-sem-nodejs) o monta do mesmo jeito no app, no ingress, na sonda, no Runner global e no doctor dele: indique-o no `.env` dele, a partir da pasta onde está `compose.quickstart.yml`, como `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, depois rode `docker compose -f compose.quickstart.yml up -d`. Ele não tem `npm start` para verificar o arquivo: quando o arquivo não existe, a inicialização para antes de substituir qualquer contêiner.

Cada contêiner lê o arquivo ao iniciar. Depois de mudar o que o arquivo contém, reinicie o OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` e `NODE_TLS_REJECT_UNAUTHORIZED` no `config.env` não chegam a nenhum contêiner, então não mudam nada: `npm run doctor` avisa quando os encontra. Não desative as verificações de certificado para alcançar um servidor assim. Qualquer pessoa na rede poderia então ler e alterar o que o OneUptime envia.

`TWILIO_CA_BUNDLE`, quando definido, indica as únicas autoridades certificadoras em que as requisições do OneUptime ao Twilio confiam: nem as públicas, nem as suas. Deixe-o vazio, e essas requisições confiam em ambas.

**Integridade do OneUptime** no Admin Dashboard avisa 30 dias antes que uma das suas autoridades certificadoras expire, e diz quando uma expirou ou quando o arquivo não pode ser lido. O pacote de suporte as lista em `trustedCaCertificates`: o nome, o emissor, a data de expiração e a impressão digital de cada uma, nunca o próprio arquivo.

## Checklist de produção

O Docker Compose executa uma única cópia de cada serviço em um único servidor, o que serve para equipes pequenas e homelabs. Antes de depender dele, passe por esta lista.

| Área | O que fazer |
| --- | --- |
| **Segredos** | Nenhum valor no `config.env` ainda é um segredo de exemplo `please-change-this-to-random-value`. Veja [Gere segredos aleatórios](#gere-segredos-aleatórios), e [Troque a senha do banco de dados](#troque-a-senha-do-banco-de-dados) para uma instalação que começou com o segredo de exemplo no `DATABASE_PASSWORD`. Só você consegue ler o `config.env`: `npm run doctor` avisa quando outros usuários do servidor conseguem, e `npm run doctor -- --fix` muda isso. Veja [Guardar os segredos no seu cofre de segredos](/docs/self-hosted/hardening#guardar-os-segredos-no-seu-cofre-de-segredos). |
| **HTTPS** | As pessoas acessam o OneUptime por HTTPS e `HTTP_PROTOCOL=https` está definido. Veja [Configurar HTTPS](#configurar-https). |
| **Cadastros** | Assim que sua equipe tiver contas, desative **Permitir cadastro** em **Configurações > Autenticação** no Admin Dashboard. |
| **Links de acesso** | A página de login oferece enviar por e-mail um link que faz a pessoa entrar, e isso precisa de um servidor de e-mail. Se você não quiser isso, desative **Permitir entrar com um link enviado por e-mail** em **Configurações > Autenticação** no Admin Dashboard. Veja [Entrar com um link enviado por e-mail](/docs/introduction/your-account#entrar-com-um-link-enviado-por-e-mail). |
| **Firewall** | Só as portas 80 e 443 (e SSH) estão abertas para a internet. O OneUptime publica a porta 5400 do PostgreSQL só em `127.0.0.1`. Feche qualquer outra porta que você publicar com o firewall do seu provedor de nuvem: as regras do `ufw` não se aplicam às portas que o Docker publica. |
| **Iniciar no boot** | O Docker inicia a cada boot, para que o OneUptime volte depois de uma reinicialização. Num servidor com systemd, `systemctl is-enabled docker` imprime `enabled`; se não imprimir, execute `sudo systemctl enable docker`. O instalador ativa isso, e `npm start` e `npm run doctor` avisam quando está desativado. |
| **Endereços dos visitantes** | A página **Integridade do OneUptime** do Admin Dashboard não avisa que várias pessoas entram a partir de um mesmo endereço. Veja [Endereços dos visitantes](#endereços-dos-visitantes). |
| **Backups** | O PostgreSQL tem backup todos os dias e as cópias saem do servidor. Veja [Backup e restauração](#backup-e-restauração). Uma restauração foi ensaiada: veja [Recuperação de desastres](/docs/installation/disaster-recovery#ensaiar-uma-restauração). |
| **E-mail** | Há um servidor de e-mail configurado em **Configurações > Notificações > E-mails** no Admin Dashboard, para que o OneUptime possa enviar convites e notificações. Veja [SMTP](/docs/emails/smtp). |
| **Disco** | O espaço livre é acompanhado. O ClickHouse cresce com a telemetria que você guarda (veja [Dimensionamento e planejamento de capacidade](/docs/installation/sizing)); o log de cada contêiner é limitado a 50 MB (3 arquivos rotacionados). A raiz de dados do Docker fica num disco com espaço para crescer: veja [Colocar os dados do OneUptime num disco próprio](#colocar-os-dados-do-oneuptime-num-disco-próprio). |
| **Atualizações** | O OneUptime é atualizado pelo menos uma vez por semana. As versões saem com frequência. Veja [Atualizar o OneUptime](#atualizar-o-oneuptime). |
| **Vigilância externa** | Alguém fora do OneUptime fica sabendo quando ele para. Veja [Monitorar o OneUptime de fora](#monitorar-o-oneuptime-de-fora). |
| **Métricas próprias** | O OneUptime envia as próprias métricas, traces e logs para algo fora dele que dispara alertas com base nelas. Veja [Monitorar o OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Alta disponibilidade** | Se precisar, passe para o [chart do Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) no Kubernetes. Veja [Mover o OneUptime](/docs/installation/move). |

### Troque a senha do banco de dados

O PostgreSQL mantém a senha com que foi criado, então mudar só o `DATABASE_PASSWORD` no `config.env` deixa o OneUptime sem acesso ao banco de dados. Para dar uma senha própria a uma instalação que começou com o segredo de exemplo, troque-a no PostgreSQL e no `config.env` ao mesmo tempo e depois inicie o OneUptime de novo:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Se você definiu `DATABASE_BACKUP_PASSWORD` e `DATABASE_RESTORE_PASSWORD`, dê a eles também o novo valor.

## Backup e restauração

O PostgreSQL guarda tudo o que você configura: monitores, incidentes, páginas de status, usuários. O `npm run backup` gera um dump dele num arquivo na pasta `Backups`, e o `npm start` o agenda para toda noite. A Enterprise Edition também pode fazer backup do PostgreSQL e do ClickHouse com agendamento, num armazenamento seu, pelo Admin Dashboard: veja [Backups](/docs/installation/backups). [Recuperação de desastres](/docs/installation/disaster-recovery) diz quanto cada forma de backup pode perder, e como ensaiar uma restauração.

:::steps
### Dê ao script de backup a senha do banco de dados

Deixe `DATABASE_BACKUP_PASSWORD` vazio no `config.env` para reutilizar `DATABASE_PASSWORD` automaticamente (ou defina uma senha dedicada se o PostgreSQL for externo).

### Execute o backup

```bash
npm run backup
```

Ele executa o Docker diretamente sem `sudo` e grava `Backups/db-<date>T<time>Z-v<version>.backup`, com o nome do momento em que começou, em UTC, e da versão do OneUptime que o fez. Depois de um backup bem-sucedido, ele exclui os que foram feitos mais de `BACKUP_KEEP_DAYS` dias antes dele (14 por padrão; 0 mantém todos), e se recusa a começar quando a pasta tem menos espaço do que o tamanho do último backup mais um quinto, em vez de encher o disco em que o banco de dados fica. Faça backup do `config.env` (especialmente do `ENCRYPTION_SECRET`, ou do arquivo que `ENCRYPTION_SECRET_FILE` indica) separadamente. Execute-o como o usuário dono do `config.env`, ou como root: ninguém mais consegue ler um `config.env` privado.

Cada execução diz ao OneUptime como foi, então Configuração do servidor, no Admin Dashboard, mostra quando o último backup terminou e avisa quando um backup falhou ou o último tem mais de uma semana. Uma execução cujo dump falhou diz isso e termina com um erro, para que um job do cron perceba.

Um backup que falha, ou nenhum feito em uma semana, é algo a corrigir na Integridade do OneUptime, e os administradores mestres são avisados pelas [Notificações de interrupção](/docs/emails/email-providers#ser-avisado-quando-o-e-mail-ou-as-sondas-param) deles, e mais uma vez quando os backups voltam a funcionar.

### Verifique o backup noturno

O `npm start` agenda o `npm run backup` todos os dias às 03:00, no horário deste servidor: com um timer do systemd, `oneuptime-backup.timer`, quando roda como root; senão em `/etc/cron.d/oneuptime-backup`; senão no seu crontab. Cada execução agendada escreve o que fez em `Backups/backup.log`, e deixa 2 GB livres no disco além do dump (um décimo de um disco menor que 20 GB): quando há menos espaço, ela não faz nenhum dump, e a Configuração do servidor diz que o backup falhou por falta de espaço em disco. Onde é um timer do systemd, este comando diz quando ele roda da próxima vez:

```bash
systemctl list-timers oneuptime-backup.timer
```

Num crontab, `crontab -l` o mostra. Para fazer o backup em outro horário, defina `BACKUP_AT` no `config.env` (como `BACKUP_AT=01:30`) e execute `npm start`. Para desativar o agendamento, defina `BACKUP_SCHEDULE=off` e execute `npm start`. `npm run doctor` avisa quando o agendamento está ausente ou desatualizado, e `npm run doctor -- --fix` o coloca de volta. O `npm start` não agenda nada enquanto os backups agendados da Enterprise Edition estão ativados, ou enquanto um job do cron seu executa `npm run backup`. `backup.sh` e `restore.sh` rodam a partir da própria pasta, então `bash /opt/oneuptime/backup.sh` funciona a partir de qualquer pasta.

### Verifique se um backup se restaura

Um backup que foi gravado ainda não é um backup que se restaura. Para verificar um, execute:

```bash
npm run backup -- --verify
```

Depois do backup, ele restaura o dump num PostgreSQL temporário no Docker, com `pg_restore --exit-on-error`, conta os projetos dele e remove o PostgreSQL temporário. Nada do que o OneUptime usa muda. Quando o dump não se restaura, a execução diz por quê e termina com um erro, e o dump é mantido. Defina `BACKUP_VERIFY=weekly` no `config.env`, e o backup noturno verifica o próprio dump uma vez por semana, e toda noite depois de uma verificação que não passou.

A verificação precisa de espaço livre em disco onde o Docker guarda os dados dele, para uma segunda cópia do banco de dados. Quando não há o suficiente, ou o Docker não consegue iniciar o PostgreSQL temporário, a verificação não roda: a execução diz por quê e termina com um erro, e o backup é mantido. Cada verificação diz ao OneUptime como foi, então a Configuração do servidor mostra quando um backup se restaurou pela última vez e quanto tempo a restauração levou. Com `BACKUP_VERIFY=weekly` e nenhuma verificação aprovada em 30 dias, a Configuração do servidor diz que não está comprovado que os backups se restauram.

### Copie os backups para fora do servidor

Um backup no mesmo disco que o banco de dados não sobrevive à perda desse disco.

Defina `BACKUP_OFFSITE_DESTINATION` no `config.env`, e o `npm run backup` copia para lá cada backup que faz, verifica se a cópia tem o tamanho do backup e exclui as cópias de lá feitas mais de `BACKUP_KEEP_DAYS` dias antes dele, nunca a que acabou de fazer. Ele copia com o rclone, na imagem Docker `rclone/rclone`, então não há nada a instalar. Vazio, como vem, os backups ficam só neste servidor. `BACKUP_OFFSITE_DESTINATION` é um destes:

- `s3://my-bucket/oneuptime`: uma pasta num bucket do Amazon S3. Coloque a região do bucket em `BACKUP_OFFSITE_REGION` (`us-east-1` quando vazio), e uma chave de acesso em `BACKUP_OFFSITE_ACCESS_KEY_ID` e `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, ou nenhuma das duas num servidor cuja instance role pode usar o bucket.
- O mesmo num armazenamento compatível com S3, como MinIO, Cloudflare R2, Backblaze B2 ou Wasabi, com o endereço dele em `BACKUP_OFFSITE_ENDPOINT`, como `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: uma pasta num servidor que você alcança por SSH. O caminho parte da raiz desse servidor, então `sftp://backup@nas.example.com/~/oneuptime` é uma pasta na pasta pessoal de `backup`, e `nas.example.com:2222` se conecta à porta 2222. Ele entra com a chave privada que `BACKUP_OFFSITE_SSH_KEY` indica, senão `~/.ssh/id_ed25519`, `id_ecdsa` ou `id_rsa`, e só num servidor cuja chave está em `~/.ssh/known_hosts`: conecte-se a ele uma vez com `ssh` para colocá-la lá. Esses são os arquivos do usuário que executa o backup; o backup noturno roda como o usuário que executou `npm start`.
- `/mnt/nas/oneuptime`: uma pasta neste servidor, como um compartilhamento de rede montado ali.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

A chave, ou a conta SSH, precisa gravar, ler, listar e excluir arquivos lá. O `npm run doctor` faz cada uma dessas coisas com um arquivo de teste e diz qual falhou, para que um erro apareça antes do backup da noite. As chaves e a frase secreta nunca são mostradas nem gravadas em `Backups/backup.log`. A exportação do ClickHouse que `--with-clickhouse` grava, descrita abaixo, é copiada com seu dump: cada um de seus arquivos é conferido para ter lá o tamanho que tem aqui, e ela é excluída lá junto com o dump. Um backup nativo do ClickHouse para `File(...)` não é copiado: ele fica no volume `oneuptime_clickhouse`, neste servidor. Para tê-lo também fora do servidor, grave-o em `S3(...)`, ou use `--with-clickhouse`.

Quando uma cópia falha, o backup fica na pasta `Backups`, a execução diz por quê e termina com um erro, e a Configuração do servidor mostra o backup como falhando: diz que o último backup não foi copiado para fora do servidor. Caso contrário, a Configuração do servidor diz se o último backup foi copiado para fora do servidor ou se está só neste servidor. Uma exportação do ClickHouse que não é copiada inteira também é uma cópia que falhou, e o que dela foi copiado é excluído lá. Quando a parte do ClickHouse é um backup nativo para `File(...)`, a Configuração do servidor diz que o backup foi copiado para fora do servidor, exceto sua parte do ClickHouse.

Para copiar também o `config.env`, com o `ENCRYPTION_SECRET` de que uma restauração precisa, defina `BACKUP_OFFSITE_INCLUDE_CONFIG=true` e uma frase secreta longa em `BACKUP_OFFSITE_PASSPHRASE`. Ao lado de cada backup, o `config.env` é copiado criptografado com essa frase secreta, como `config-<date>T<time>Z-v<version>.env.enc`. Para lê-lo, com o OpenSSL 1.1.1 ou posterior, que pede a frase secreta:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Guarde a frase secreta em outro lugar que não este servidor, como um gerenciador de senhas: sem ela, a cópia do `config.env` não pode ser lida.
:::

Só o próprio servidor alcança o PostgreSQL: ele responde na porta 5400 de `127.0.0.1`. Para fazer o backup a partir de outra máquina, abra um túnel SSH nessa máquina e depois conecte-se à porta 5400 dela mesma:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Publique o PostgreSQL em um endereço de uma rede privada
Se uma ferramenta da sua rede privada precisa alcançar o PostgreSQL sem túnel, publique-o também no endereço do servidor nessa rede, em uma porta própria. Crie o `docker-compose.override.yml` ao lado do `docker-compose.yml`; o `npm start` e o `npm run update` o leem:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Coloque o endereço privado do próprio servidor no lugar de `10.0.0.5`, nunca um público, e antes dê ao PostgreSQL uma senha própria (veja [Troque a senha do banco de dados](#troque-a-senha-do-banco-de-dados)). Depois execute `npm start`, e o PostgreSQL passa a responder também na porta 5401 desse endereço.
:::

O ClickHouse guarda sua telemetria no volume do Docker `oneuptime_clickhouse`. Para fazer backup do ClickHouse junto com o PostgreSQL:

- **Instâncias pequenas**: passe `--with-clickhouse` (`npm run backup -- --with-clickhouse`, ou defina `BACKUP_CLICKHOUSE=true` em `config.env`) para exportar cada tabela do ClickHouse para `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Grandes volumes de telemetria (`BACKUP DATABASE` nativo)**: defina `CLICKHOUSE_BACKUP_DESTINATION` em `config.env` para o lugar onde o ClickHouse grava o backup, e execute `npm run backup -- --clickhouse-native-backup` (ou defina `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` o mantém no volume `oneuptime_clickhouse`, sem nada para configurar; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` o mantém fora do servidor. O ClickHouse o grava comprimido, sem passar linhas pelo script.

`--with-clickhouse` salva uma única vez cada tabela que contém linhas, e não as tabelas e visões construídas sobre elas, que o OneUptime recria por conta própria. As linhas são gravadas sem compressão, e uma execução é recusada quando a pasta não tem espaço para elas. Nenhuma das duas formas salva os cofres de endereços e de usuários dos Eventos de segurança, que guardam quem era um endereço ou um usuário por apenas 30 dias.

No destino de um backup nativo, `{BACKUP}` vira o nome do dump, então cada backup tem um lugar próprio: o ClickHouse não sobrescreve nenhum backup, por isso um destino com `{DAY}` falha um mês depois, quando o backup daquele dia já está lá. Um backup `File(...)` precisa de espaço no disco do ClickHouse, e uma execução é recusada quando há pouco; ele é excluído junto com seu dump. Um no S3 permanece até que as regras de ciclo de vida do próprio bucket o excluam. As chaves nunca aparecem em uma linha de comando nem no que o backup imprime.

Quando a parte do ClickHouse de uma execução falha, a execução termina com um erro, e a Configuração do servidor mostra o backup como falhando: diz que o PostgreSQL teve backup, mas o backup do ClickHouse falhou.

Para restaurar o ClickHouse junto com o PostgreSQL, execute `npm run restore -- --with-clickhouse`. Ele restaura a exportação em um novo banco de dados do ClickHouse e só então o coloca no lugar do banco do OneUptime, que mantém como `oneuptime_old_<time>`, sem suas visões materializadas. Se uma etapa falhar, o banco de dados do ClickHouse permanece como estava. Quando estiver satisfeito com os dados restaurados, exclua o antigo com o comando que a restauração mostra no final.

Para restaurar um backup nativo em vez disso, execute `npm run restore -- --clickhouse-native-restore`: ele é restaurado da mesma forma. O backup anota para onde foi, sem suas chaves, ao lado do dump em `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, então um no S3 é restaurado com as chaves de `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` também o restaura quando o backup não tem exportação. Para restaurar um de outro lugar, indique-o: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Para restaurar o PostgreSQL, mantenha o PostgreSQL em execução e configure `DATABASE_RESTORE_*` no `config.env` (deixar `DATABASE_RESTORE_PASSWORD` vazio reutiliza `DATABASE_PASSWORD`). Depois execute `npm run restore` (ou `bash restore.sh`): ele restaura o backup mais recente da pasta `Backups` e, antes de perguntar, mostra quando esse backup foi feito, há quanto tempo, o tamanho dele e a versão que o fez, e lista os cinco mais recentes. Para restaurar outro, indique-o: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, ou defina `DATABASE_RESTORE_FILENAME` com o nome dele. Os backups que uma versão mais antiga nomeou `db-<day of the month>.backup` se restauram da mesma forma. Antes de perguntar, ele também verifica se o `ENCRYPTION_SECRET` é a chave com que o backup foi criptografado, e para quando não é: defina `ENCRYPTION_SECRET` com o valor que ele tinha na instalação que fez o backup e depois execute-o de novo. Um backup feito enquanto o `ENCRYPTION_SECRET` era rotacionado precisa das duas chaves dessa rotação, como a instalação que o fez as tinha: a nova como `ENCRYPTION_SECRET` e a que ela substituiu como `ENCRYPTION_SECRET_PREVIOUS`.

A restauração para o próprio OneUptime e o inicia de novo no final, então deixe-o rodando. Antes de mudar qualquer coisa, ela salva o banco de dados como está em `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` pula isso). Ela restaura o backup num novo banco de dados, atualiza-o para a versão do OneUptime instalada e só então o coloca no lugar do banco de dados do OneUptime, que mantém como `oneuptimedb_old_<time>`. Se uma etapa falhar, ela diz qual, e o banco de dados do OneUptime fica como estava. Quando estiver satisfeito com os dados restaurados, exclua o banco de dados antigo com o comando que a restauração mostra no final.

Um backup se restaura na versão do OneUptime que o fez, ou numa mais nova. Para voltar a uma versão mais antiga com um backup que ela fez, execute `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: ele faz checkout dessa versão e coloca o backup no lugar do banco de dados antes de iniciá-la, como descreve [Voltar no Docker Compose](/docs/installation/upgrading#voltar-no-docker-compose). `npm run rollback` volta até a 14.0.94: para uma versão mais antiga, faça checkout da tag dela e defina `APP_TAG` para ela, como diz essa seção, depois restaure um backup que essa versão fez. Com um PostgreSQL próprio (`DATABASE_RESTORE_HOST`), o usuário dele precisa do direito de criar bancos de dados (`ALTER USER <user> CREATEDB;`), e tem de ser o dono do banco de dados do OneUptime ou um superusuário.

> [!CAUTION]
> O `restore.sh` substitui o banco de dados inteiro pelo backup: tudo o que mudou desde que o backup foi feito some do OneUptime. Ele pergunta antes de começar; confira o backup e o nome do banco de dados que ele mostra.

## Execute só o que você precisa

Muitos servidores executam o OneUptime para uma única tarefa, como monitorar sites e publicar uma página de status. Um administrador master pode desativar os produtos que ninguém usa, para todos os projetos do servidor de uma vez, em **Configurações > Produtos** no Admin Dashboard.

- As **predefinições** ajustam todos os botões com um clique: **Monitoramento e páginas de status** mantém Monitores, Incidentes, Plantão, Páginas de status e Manutenção programada; **Resposta a incidentes** acrescenta Alertas, SLOs, Fluxos de trabalho e Runbooks; **Tudo** mantém todos os produtos. **Escolher produtos um a um** liga ou desliga um único produto. Usuários, Equipes e Configurações do projeto estão sempre ativados.
- Um produto desativado some do menu **Produtos** de cada projeto, do Início e da pesquisa, e **Configurações do projeto > Produtos** o mostra como desativado. Um link para uma das páginas dele diz que o produto está desativado neste servidor e quem pode ativá-lo.
- A API, os fluxos de trabalho e os apps do Slack, do Microsoft Teams, do Mattermost e do Matrix se recusam a criar, alterar ou excluir os registros do produto, e o Pergunte à IA o deixa de fora. A leitura continua funcionando, porque os produtos que continuam ativados mostram registros de outros: um incidente cita seus monitores.
- A OneUptime AI não inicia nenhum trabalho no produto: nenhuma investigação, rascunho de post-mortem, correção, correção de código ou insight. Enquanto Runbooks estiver desativado, um runbook continua sendo executado pelo próprio agendamento, webhook e regras, e nada mais inicia um: nem uma pessoa, nem a correção automática, nem a OneUptime AI, nem um playbook de segurança, nem um fluxo de trabalho.
- Nada é excluído, e o que já está em execução continua rodando: os monitores continuam verificando, as páginas de status publicadas continuam no ar e a telemetria continua chegando, a menos que você também pare a ingestão. Um produto ativado de novo volta como estava.

Para definir os produtos como código, defina `SERVER_PRODUCTS` no `config.env` (Helm: `products.onThisServer`) como `everything`, `monitoring-and-status-pages`, `incident-response` ou os produtos que devem continuar ativados, pela chave, como `monitors,incidents,on-call,status-pages`. É um valor inicial: assim que um administrador salva **Configurações > Produtos**, vale o que ele salvou.

### O perfil Monitoramento e páginas de status

Para um servidor que só monitora sites e APIs e publica páginas de status, defina estes valores no `config.env` e depois execute `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Configuração | O que faz |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Todo projeto oferece Monitores, Incidentes, Plantão, Páginas de status e Manutenção programada. |
| `DISABLE_TELEMETRY_INGESTION=true` | O OneUptime não guarda nenhum dos logs, métricas, traces ou perfis que recebe. Os traps SNMP que as sondas encaminham também não são guardados como logs, mas continuam abrindo incidentes e alertas pelos monitores que os vigiam. Registros, Métricas, Traços, Perfis de desempenho e Exceções aparecem como desativados. |
| `GLOBAL_RUNNER_REPLICAS=0` | O serviço `global-runner` não inicia. Só os runbooks e as correções de código da OneUptime AI o usam. |
| `MQTT_INGEST_ENABLED=false` | Os listeners MQTT para os quais os dispositivos IoT enviam dados ficam desativados. |

Seis serviços continuam rodando: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` e `clickhouse`. O ClickHouse fica, porque os monitores guardam nele seus resultados e logs. No Kubernetes, defina `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` e `globalRunner.enabled: false` nos seus values do Helm.

**Do que ele precisa.** Medido na versão 18.3.0 com Docker Compose, cada serviço limitado aos mesmos 4 núcleos de CPU, como em um servidor de 4 núcleos. A memória é a que o `docker stats` informa, a média de cinco leituras com 30 segundos de intervalo:

| Serviço | Em repouso | Com 100 monitores |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Total | 1.964 MiB | 2.006 MiB |

Em repouso é 10 minutos depois que o OneUptime fica pronto, sem monitores. Com 100 monitores é 30 minutos depois de adicionar 100 monitores Website que verificam a cada minuto e uma página de status pública que os mostra. Enquanto o OneUptime inicia, os serviços usam mais por um ou dois minutos: até 3.639 MiB juntos. Em repouso, nenhum usou mais de um décimo de um núcleo de CPU.

Depois desses 30 minutos, os dados do PostgreSQL ocupavam 189 MiB e os do ClickHouse 322 MiB, quase tudo logs do próprio ClickHouse: as verificações dos monitores ocupavam menos de 2 MiB.

Então este perfil roda em um servidor com 4 núcleos de CPU e 6 GB de memória, com folga para o sistema, o Docker e uma atualização. O nginx em `ingress` inicia um worker por núcleo, então em um servidor com mais núcleos ele usa mais: cerca de 655 MiB com 32 núcleos.

Com as configurações padrão, uma sonda verifica até 50 monitores ao mesmo tempo: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) de 10 monitores cada (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Ela pede mais assim que tem espaço, por isso não fica limitada a 50 monitores por minuto: medida com 252 monitores de site, API e porta que verificam a cada minuto, ela verificou cada um deles a cada minuto. A medição acima manteve essas configurações padrão: a sonda verificou cada um dos 100 monitores a cada minuto. Uma sonda que se atrasa avisa na Integridade do OneUptime, no Painel do administrador: aumente qualquer uma das duas configurações no `config.env` para que ela verifique mais ao mesmo tempo.

## Limites de memória

Em um servidor onde o Docker tem menos de 16 GB de memória, `npm start` dá ao ClickHouse, ao Valkey e ao `probe-1` um limite de memória próprio e o grava em `config.env`. Os serviços do próprio OneUptime não executam mais Node.js e não têm limite a definir: `npm start` reserva em vez disso uma parte da memória para cada um, tanta quanto tinha o seu heap de Node.js. Assim, um momento de carga faz um serviço trabalhar dentro do próprio limite, em vez de esgotar a memória do servidor inteiro. Com os buffers compartilhados do PostgreSQL e as partes reservadas, os limites somam cerca de quatro quintos da memória, e `npm start` mostra o que definiu.

| Configuração | O que limita | Parte da memória | No mínimo |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | O ClickHouse, em bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | O Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` e `browser-runner`, cada um separadamente: a sonda e os navegadores das suas execuções sintéticas | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` é de 2048 MB em todo servidor onde é definido: espaço no `browser-runner` para uma execução sintética de até 1,5 GiB, então `probe-1` faz suas execuções sintéticas uma por vez, e o log do `browser-runner` diz isso ao iniciar. Ele não entra nos quatro quintos, porque o navegador de uma execução, em geral de 600 a 900 MiB, ocupa a memória só enquanto a execução dura. Enquanto `config.env` definir `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` ou `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` não dá nenhum limite a `probe-1`, e diz isso a cada inicialização: um `config.env` da versão 18.3.0 ou anterior os define como `4` e `1610612736`, quatro execuções ao mesmo tempo de até 1,5 GiB cada, que não cabem em 2048 MB. Esvazie os dois para que o limite seja definido.

O `npm start` preenche uma configuração vazia ou ausente, e mantém um valor que você definiu: uma configuração que você esvaziar é dimensionada de novo na próxima inicialização. Com 16 GB ou mais, ele não define nenhuma, e cada serviço mantém o próprio padrão. Ele também não define nenhuma com a sobreposição de pouca RAM, que limita ela mesma cada contêiner. Uma instalação de antes dessas configurações tem `VALKEY_MAX_MEMORY=2gb` no `config.env`, que o `npm start` mantém: quando ele disser que os limites somam memória demais, esvazie essa configuração.

O `npm start` também grava no `config.env` a memória para a qual dimensionou os limites, como `ONEUPTIME_MEMORY_SIZED_FOR`. Quando a memória do Docker muda mais de 5%, como quando você redimensiona o servidor, ele dimensiona de novo cada limite que ainda tem o valor que ele gravou. Com 16 GB ou mais, e sem a sobreposição de escala, ele os esvazia, para que cada serviço volte ao próprio padrão. Ele mostra cada limite que mudou. Um limite que você mudou fica como você o definiu; quando é menor que a metade do que o `npm start` lhe daria, o `npm start` diz isso a cada inicialização.

O ClickHouse recusa uma consulta que o levaria além do limite, e um Valkey cheio recusa gravações, que os remetentes de telemetria tentam de novo. Um `config.env` de antes da 19.0.0 ainda pode conter os heaps de Node.js que o `npm start` gravou, como `APP_NODE_MAX_HEAP_MB`: o `npm start` esvazia cada um que ainda tenha o valor que ele gravou, já que nada mais os lê, e o servidor nomeia o que você mesmo definiu.

Com a sobreposição de escala, o `npm start` dimensiona os limites em todo servidor, também nos de 16 GB ou mais, e reserva uma parte para cada réplica dos serviços `worker`, `critical-worker` e `telemetry-writer` da sobreposição. O Valkey dela usa `SCALE_VALKEY_MAX_MEMORY`, 4 GB quando vazio, em vez de `VALKEY_MAX_MEMORY`, e o PostgreSQL, 1 GB de buffers compartilhados. A sobreposição só inicia esse Valkey quando `COMPOSE_PROFILES` cita um perfil, qualquer um: com a sobreposição sozinha, o `npm start` não conta nenhum e deixa os 4 GB para o ClickHouse. Por isso as partes dos serviços são menores, e o ClickHouse fica com o que sobra de 85% da memória. Nenhum serviço tem mais de 8096 MB reservados.

| Configuração | O que limita | Parte da memória | No mínimo |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | O ClickHouse, em bytes | O resto de 85% | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` e `browser-runner`, cada um separadamente: a sonda e os navegadores das suas execuções sintéticas | 1/8 | 2048 MB |

Num servidor de 16 GB com cada camada nas suas duas réplicas, os limites chegam a 85% da memória. O `probe-1` faz uma execução sintética por vez num servidor de 16 GB, duas ao mesmo tempo com 32 GB e quatro com 64 GB. Quando `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` ou `TELEMETRY_WRITER_REPLICAS` roda mais réplicas e leva os limites além de nove décimos da memória, o `npm start` indica a configuração a diminuir. Tire a sobreposição num servidor de 16 GB ou mais, e o `npm start` esvazia os limites que gravou.

## Perfis de pouca RAM e escala

Dois arquivos de sobreposição do Compose acompanham `docker-compose.yml` para dimensionar o OneUptime em hosts restritos ou servidores multinúcleo sem editar o arquivo base.

### Sobreposição de pouca RAM (servidores de 4–8 GB)

Aplique `docker-compose.low-ram.yml` para limitar a memória dos contêineres, ajustar o PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), limitar o Valkey (`VALKEY_MAX_MEMORY=256mb`) e os caches de marcas do ClickHouse (`64 MiB` / `32 MiB`), desativar a ingestão de telemetria e ignorar `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

A sobreposição limita o `ingress` a 512 MiB e o nginx nele a dois workers em vez de um por núcleo, então ele não precisa de mais memória em um servidor com mais núcleos. Para outro número, defina `NGINX_WORKER_PROCESSES` no `config.env` e execute o comando acima de novo: cada worker usa cerca de 7 MiB, e com quatro o `ingress` usou 359 MiB na versão 18.3.0.

O `npm start`, o `npm run update` e os outros scripts npm acrescentam a sobreposição enquanto o `config.env` a indica, com um `docker-compose.override.yml` depois dela quando você mantém um. `SERVER_PRODUCTS=monitoring-and-status-pages` dá a todo projeto os produtos para os quais a sobreposição é dimensionada: monitoramento, páginas de status, incidentes e plantão. A ingestão de telemetria fica desativada com a sobreposição, diga o que disser o `SERVER_PRODUCTS`.

Onde o Docker tem menos de 8 GB, o instalador pergunta se deve rodar este perfil, e o `npm start` também pergunta num terminal: a resposta vai para o `config.env`, e `ONEUPTIME_COMPOSE_OVERLAY=none` guarda um não, para que nenhum dos dois pergunte de novo. Para rodar a stack completa, defina `ONEUPTIME_COMPOSE_OVERLAY=none` e `SERVER_PRODUCTS` com os produtos que você quer, depois execute `npm start`. Um `config.env` que indica a sobreposição em `COMPOSE_FILE`, como este guia dizia antes, continua funcionando.

### Sobreposição de escala e perfis opcionais (servidores de 16+ GB)

Aplique `docker-compose.scale.yml` para aumentar os limites de memória do PostgreSQL, ClickHouse e Valkey e isolar opcionalmente camadas dedicadas de `worker`, `critical-worker`, `telemetry-writer` e `pgbouncer` usando perfis do Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Coloque isto no `config.env`, mantendo só os perfis que você usa e as configurações deles da tabela abaixo, depois execute `npm start`. O `npm start` e o `npm run update` rodam o Compose com o `config.env`, então os dois mantêm a sobreposição e os perfis dela. `COMPOSE_PROFILES` lista todo perfil que você usa: com o ClamAV incluído, `COMPOSE_PROFILES=clamav,worker`. Eles também mantêm um `docker-compose.override.yml`: o Compose só o lê por conta própria enquanto `COMPOSE_FILE` não está definido, então eles o acrescentam depois dos arquivos que `COMPOSE_FILE` indica.

| Perfil | O que adiciona | Configurações correspondentes em `config.env` |
| --- | --- | --- |
| `worker` | Workers que executam as tarefas em segundo plano no lugar de `app` (`WORKER_REPLICAS`, padrão `2`). | Defina `DISABLE_QUEUE_WORKERS=true` para que `app` atenda apenas API/UI/ingestão. |
| `critical-worker` | Workers que cuidam sozinhos dos acionamentos e escalonamentos de plantão, dos resultados das sondas, das avaliações dos monitores de telemetria e dos acompanhamentos dos novos incidentes, para que uma enxurrada de telemetria não os atrase (`CRITICAL_WORKER_REPLICAS`, padrão `2`). | Defina `WORKER_QUEUES=-critical` para que `app` e `worker` deixem essas filas para eles. |
| `telemetry-writer` | Camada de gravação fan-in de tamanho fixo para o ClickHouse (`TELEMETRY_WRITER_REPLICAS`, padrão `2`). | Defina `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Agrupador transacional de conexões PgBouncer na porta interna `6432`. | Defina `DATABASE_HOST=pgbouncer` e `DATABASE_PORT=6432`. |

O `npm start` para antes de iniciar qualquer coisa enquanto o `config.env` entrega trabalho a uma camada que não rodaria, e diz o que acrescentar: `DISABLE_QUEUE_WORKERS=true` sem nenhum serviço `worker` deixaria as filas sem ninguém, então nenhuma notificação seria enviada e nenhum job agendado rodaria, e `WORKER_QUEUES=-critical` sem nenhum serviço `critical-worker` deixaria os acionamentos sem ninguém. Quando uma camada roda em outro servidor, como workers que pegam seus jobs no PostgreSQL deste servidor, indique-a no `config.env`, como em `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Os contêineres `worker` iniciam apenas os workers de fila (`APP_ROLE=worker`), e os contêineres `telemetry-writer` apenas os endpoints de telemetria (`APP_ROLE=telemetry-writer`): nenhum deles atende a API, a interface ou a documentação, nem escuta OTLP por gRPC ou MQTT. Para que um deles inicie também a API, a interface e a documentação, defina `WORKER_APP_ROLE=all` ou `TELEMETRY_WRITER_APP_ROLE=all` no `config.env`. Os contêineres `critical-worker` iniciam só os workers das filas críticas (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), seja qual for o `WORKER_QUEUES` que o `config.env` dá aos outros.

Com a sobreposição, o `npm start` dimensiona os limites de memória para o servidor e reserva uma parte da memória para cada `worker`, `critical-worker` e `telemetry-writer`, como diz a seção de limites de memória acima.

Você também pode ajustar os limites dos armazenamentos de dados diretamente no `config.env` por meio de `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` e da memória do Valkey: com esta sobreposição, ela é `SCALE_VALKEY_MAX_MEMORY` (`4gb` quando vazia), não `VALKEY_MAX_MEMORY`.

Com o perfil `pgbouncer`, o PostgreSQL vê só as conexões que o pool do PgBouncer abre: no máximo `PGBOUNCER_DEFAULT_POOL_SIZE` (200 por padrão), limitado por `PGBOUNCER_MAX_DB_CONNECTIONS`. Quando todas estão em uso, as instruções esperam no PgBouncer e, depois de `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 segundos), são recusadas. **Integridade > Capacidade** lê o pool do PgBouncer: quando uma instrução já esperou um segundo nele, ou há instruções esperando em duas leituras com um segundo de intervalo, **Conexões do PostgreSQL** está perto do limite e os administradores mestres recebem um e-mail. Um pool cheio sem nada esperando está saudável. Aumente `PGBOUNCER_DEFAULT_POOL_SIZE` no `config.env`, dentro de `PGBOUNCER_MAX_DB_CONNECTIONS` (450 por padrão) e `POSTGRES_MAX_CONNECTIONS` (500 por padrão), aumentando esses também quando precisar de mais, e execute `npm start`. Ou dê mais CPU ao PostgreSQL, para que cada instrução segure a conexão por menos tempo. Além das conexões do pool, o PostgreSQL tem uma para cada servidor que executa trabalhos em segundo plano, pela qual ele fica sabendo dos novos trabalhos.

Para manter a sobreposição e os perfis dela ativos no `npm start` e no `npm run update`, defina-os no `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` e `COMPOSE_PROFILES` com os perfis que você roda, como `worker,pgbouncer`. O `config.example.env` lista todas as configurações que a sobreposição lê.

Para saber se um servidor precisa da sobreposição, abra **Admin Dashboard → Integridade do OneUptime → Capacidade**. O **Plano de capacidade** diz se algo no servidor está justo: um limite quase atingido, ou telemetria recusada. Quando é o caso, ele mostra as linhas do `config.env` que rodam as camadas do perfil `medium`, mescladas com os arquivos e os perfis que o `config.env` já indica, seguidas de `npm start`.

## Colocar os dados do OneUptime num disco próprio

O PostgreSQL, o ClickHouse, o Valkey e o ClamAV guardam os dados em volumes do Docker, sob a raiz de dados do Docker: `/var/lib/docker`, a menos que você a tenha movido. Na maioria dos servidores na nuvem, ela fica no pequeno disco do sistema, mesmo quando um disco maior está conectado para os dados, então o OneUptime enche o disco do sistema e deixa o maior vazio. O `npm start` avisa quando a raiz de dados do Docker está num disco de menos de 100 GB enquanto um maior está montado, e o `npm start` e o `npm run doctor` avisam quando menos de um quinto do disco dela está livre. Para ver onde o Docker guarda os dados, e quanto espaço esse disco tem:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Estes passos movem a raiz de dados do Docker, e com ela os dados do OneUptime, para um disco montado em `/data`: coloque no lugar dele o ponto de montagem do seu disco. O OneUptime fica fora do ar desde o primeiro passo até iniciar de novo, e a cópia demora mais quanto mais dados houver. Se o Docker usa o armazenamento de imagens do containerd, as imagens ficam em `/var/lib/containerd`, no disco do sistema: os dados do OneUptime se movem do mesmo jeito. Num servidor novo não há nada a copiar: antes do primeiro `npm start`, defina `data-root` como diz o terceiro passo, depois execute `sudo systemctl restart docker`.

:::steps
### Pare o OneUptime e o Docker

Na pasta `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copie os dados do Docker para o disco

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

O `rsync` mantém o dono e as permissões de cada arquivo: instale-o primeiro se o servidor não o tiver. A raiz de dados antiga fica, renomeada, até o OneUptime rodar a partir da nova.

### Aponte o Docker para o disco

Defina `data-root` em `/etc/docker/daemon.json`. Se o arquivo não existir, crie-o com isto:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Se existir, acrescente a linha `data-root` dentro das chaves dele, com uma vírgula entre ela e a linha anterior.

### Inicie o Docker e o OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

O segundo comando imprime `/data/docker`. Se o Docker ou o OneUptime não iniciar, deixe tudo como estava: execute `sudo systemctl stop docker docker.socket`, tire a linha `data-root` de `/etc/docker/daemon.json`, execute `sudo mv /var/lib/docker.old /var/lib/docker` e `sudo systemctl start docker`, depois `npm start`.

### Exclua a cópia antiga

Quando o OneUptime mostrar seus monitores, incidentes e telemetria como antes:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Aumentar o disco

Quando o disco em que o Docker guarda os dados enche, um servidor na nuvem pode aumentá-lo no lugar enquanto o OneUptime roda. Aumente o disco no console do seu provedor, depois aumente a partição e o sistema de arquivos dele no servidor. Para ver quais são:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Para um sistema de arquivos ext4 na partição 1 de `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Para XFS, aumente o sistema de arquivos com `sudo xfs_growfs` e o ponto de montagem dele, como `sudo xfs_growfs /`. Um disco sem partições só precisa que o sistema de arquivos seja aumentado. Com LVM, aumente a partição, depois o volume físico e o volume lógico com o sistema de arquivos dele, como `sudo pvresize /dev/sda2` e `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. O `growpart` vem no pacote `cloud-guest-utils` (`cloud-utils-growpart` em sistemas baseados em RHEL).

## Executar as operações do dia a dia

`./oneuptime`, na pasta em que o OneUptime está instalado, executa as operações do dia a dia de uma instalação Docker Compose. Cada uma age só no projeto Compose desta instalação: nenhum comando para ou remove os contêineres, as imagens ou os volumes de qualquer outra coisa no servidor.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` e `restart` só precisam do Docker, então funcionam num servidor sem Node.js nem npm. Os outros comandos executam os mesmos scripts que `npm start`, `npm run update` e os demais, com Node.js e sem npm, exceto `upgrade`, que precisa do npm como o `npm run upgrade`. Os scripts do npm continuam funcionando. Passe o serviço ao `npm run logs` depois de `--`, como em `npm run logs -- app`: o npm avisa que `--services=app` vai deixar de funcionar. Quando o `./oneuptime doctor` executa o doctor, as correções dele citam comandos `./oneuptime`.

### Mudar o endereço, o HTTPS ou os produtos

O instalador pergunta o endereço em que as pessoas abrem o OneUptime, como elas se conectam por HTTPS e quais produtos ele roda, mas só num servidor novo. `./oneuptime configure` faz as mesmas perguntas numa instalação que você já tem. Cada pergunta mostra o valor atual do `config.env`, que você mantém pressionando Enter. Ele muda só as configurações que você mudou e depois inicia o OneUptime com elas. O Docker Compose recria só os contêineres cujas configurações mudaram.

```bash
./oneuptime configure
```

Para dar as respostas sem que elas sejam perguntadas, como num script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` aceita `http`, `letsencrypt` ou `proxy` (o seu próprio proxy reverso). `--products` aceita `everything`, `monitoring-and-status-pages` ou `incident-response`. Acrescente `--no-restart` para mudar o `config.env` sem iniciar o OneUptime.

Para ler ou mudar uma configuração e depois iniciar o OneUptime com ela:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` diz quais serviços leem a configuração, que o `./oneuptime start` recria com ela. Ele recusa um nome que nenhuma parte do OneUptime lê, e indica a configuração que você provavelmente quis dizer.

### Iniciar o OneUptime quando o servidor liga

```bash
./oneuptime enable-boot
```

Isso faz o systemd iniciar o Docker quando o servidor liga. O Docker então inicia de novo os contêineres do OneUptime.

## Atualizar o OneUptime

Faça backup primeiro e depois execute:

```bash
git checkout release
npm run update
```

O `npm run update` adiciona ao seu `config.env` as configurações novas do `config.example.env` (seus próprios valores ficam), baixa as imagens novas e inicia a nova versão. Como o `npm start`, ele termina com **OneUptime is up!**

As configurações novas vão para o fim do `config.env`, abaixo de uma linha que indica a versão, cada uma com o comentário do `config.example.env` que a explica, e o `npm run update` mostra os nomes delas. Uma configuração que nenhuma versão lê mais fica onde está: o `npm run update` a indica, para que você possa apagar a linha dela.

A versão que está rodando continua atendendo enquanto a nova inicia. Primeiro rodam as migrações de banco de dados da nova versão, em um contêiner próprio. A maioria leva segundos. Uma que cria um índice numa tabela grande, ou espera por um bloqueio, pode levar muitos minutos. Deixe-a terminar: pará-la desfaz a migração, e o próximo `npm start` a executa de novo. Depois, o app novo inicia ao lado do antigo e assume quando fica pronto. Nesse meio-tempo, o OneUptime não responde por cerca de dois segundos, enquanto o Docker substitui o `ingress`. Se o app novo não ficar pronto, o antigo continua atendendo, e o `npm run update` para e diz por quê, com as últimas linhas do log dele.

O Docker dá ao app antigo um minuto para parar. O app usa esse tempo para terminar os trabalhos em segundo plano que está executando e para salvar os dados que mantém em memória. Um trabalho que ainda esteja em execução perto do fim desse minuto é interrompido, e a fila o inicia de novo depois de alguns minutos.

O segundo app precisa de 512 MB de memória livre por cerca de um minuto. Com menos, o `npm start` diz isso, o app antigo para primeiro, e o OneUptime não responde até o novo ficar pronto. As migrações então rodam quando o app novo inicia, e o Docker dá a ele 20 minutos. Se elas levarem mais, o `npm run update` para com `dependency failed to start`, e o `npm run doctor` indica a migração que ainda está rodando. Quando ela terminar, execute `npm start` para iniciar o resto.

Antes de baixar, o `npm run update` verifica se o disco onde o Docker guarda as imagens tem espaço para as novas: mais ou menos o que ocupam as imagens do OneUptime que rodam agora, e mais 2 GB para os bancos de dados. Se houver menos, ele para antes de mudar qualquer coisa e diz quanto liberar; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` atualiza mesmo assim. Quando a nova versão está no ar, ele remove as imagens de versões anteriores que nenhum contêiner usa, para que não encham o disco a cada atualização. Ele remove só imagens do OneUptime que ficaram sem tag e as que esta instalação executou, nunca uma imagem que um contêiner usa, e nunca um volume. Uma imagem com tag fica enquanto outra instalação no servidor ainda puder precisar dela, como uma cópia de staging parada: ela é citada, com o `docker image rm` que a remove quando nada mais precisar dela. Para mantê-las, execute `npm run update -- --keep-old-images` ou defina `ONEUPTIME_KEEP_OLD_IMAGES=true` no `config.env`. O `npm run cleanup` as remove sempre que você o executa.

O `npm run update` também verifica o que o download precisa antes de mudar qualquer coisa, como o `npm start` faz: ele avisa quando este servidor sai por um proxy e o daemon do Docker não tem nenhum, e para diante de um `IMAGE_REGISTRY` que o Docker Compose recusa. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` pula essas verificações. Quando o download falha, o Docker diz por quê, e o `npm run update` diz onde isso deixa você: a versão que rodava continua rodando, e os arquivos desta pasta e o `config.env` já são os da nova versão. Quando o Docker conseguir baixar, rode `npm run update` de novo.

Antes de mudar qualquer coisa, o `npm run update` pergunta se deve executar `npm run backup`. Com os backups da Enterprise Edition configurados e os backups agendados ativados, ele faz a aplicação que está rodando fazer o backup do PostgreSQL em vez disso, quando a nova versão tem migrações de banco de dados a executar, e espera por esse backup: quando ele falha, a atualização para com o erro dele e não muda nada. Com o `npm run backup` agendado toda noite e ninguém no terminal para responder, como num cron job, ele executa primeiro o `npm run backup`, a menos que a nova versão não tenha nenhuma migração a executar. `ONEUPTIME_SKIP_BACKUP=true npm run update` não faz backup nenhum, e `SKIP_PRE_UPGRADE_BACKUP=true npm run update` não faz o da Enterprise Edition.

O `npm run upgrade` faz tudo isso, e mais: ele para antes de mudar qualquer coisa quando o `npm run doctor` encontra algo a corrigir, e diz depois o que surgiu e o que sumiu. Veja [Atualizar com um só comando](/docs/installation/upgrading#atualizar-com-um-só-comando).

Passar para uma nova versão principal (da 13 para a 14, por exemplo) pode exigir mais: leia [Atualizar o OneUptime para uma nova versão](/docs/installation/upgrading) antes de começar.

`APP_TAG=release` no `config.env` sempre baixa a versão mais recente da Community Edition. Para ficar em uma versão, defina `APP_TAG` com o número dela, por exemplo `14.0.22`. Para a Enterprise Edition, as tags são `enterprise-release` e `enterprise-14.0.22`.

Para seguir o canal estável em vez disso, defina `APP_TAG=stable` (`enterprise-stable` para a Enterprise Edition) e execute `npm run update`: esta pasta passa então a seguir o branch `stable`, que contém a versão mais nova que já está disponível há uma semana sem nenhuma versão de correção. [Canais de versão](/docs/installation/upgrading#canais-de-versão) diz mais.

Para passar para uma versão e ficar nela, execute `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: ele faz checkout dos arquivos dessa versão e define `APP_TAG` com ela, para que as imagens da versão rodem com os próprios arquivos dela. O `npm run update` para antes de mudar qualquer coisa quando a atualização pularia uma versão principal, e mostra este comando para cada versão principal, uma de cada vez.

Num servidor sem acesso à internet, o `npm run update` pega a release de um pacote que o `air-gap.sh` salvou numa máquina que alcança o GitHub e o Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` o verifica, carrega as imagens dele e passa os arquivos para essa release, sem `docker compose pull`. Quando o `npm run update` não consegue alcançar o GitHub e não tem pacote, ele diz isso e não muda nada. `IMAGE_REGISTRY` no `config.env` baixa cada imagem do seu próprio registry em vez do Docker Hub. Veja [Docker Compose sem acesso à internet](/docs/installation/air-gapped#docker-compose).

Uma configuração que ainda está num padrão que uma versão posterior mudou de propósito não é um valor seu: o `npm run update` define o novo padrão, ou diz o que mudou quando o novo padrão muda o que o OneUptime faz, como lista [Configurações cujo padrão mudou](/docs/installation/upgrading#configurações-cujo-padrão-mudou). `ONEUPTIME_KEEP_OLD_DEFAULTS` no `config.env` mantém as configurações que ele indica.

Antes de fazer backup de qualquer coisa ou baixar uma imagem, o `npm run update` lista as mudanças incompatíveis entre a versão que roda e aquela para a qual ele passa, com o título que as notas de cada versão lhes dão, e num terminal pergunta se deve continuar, como diz [Mudanças incompatíveis entre versões](/docs/installation/upgrading#mudanças-incompatíveis-entre-versões).

### Mudar o PostgreSQL para uma versão principal mais nova

Uma nova instalação roda o PostgreSQL 17: o `npm start` define `POSTGRES_VERSION=17` no `config.env` antes da primeira inicialização do PostgreSQL. Uma instalação cujo `config.env` não tem `POSTGRES_VERSION`, como toda instalação feita antes disso, roda o PostgreSQL 15, que chega ao fim da vida útil em 11 de novembro de 2027: a Integridade do OneUptime avisa a partir de seis meses antes dessa data. O PostgreSQL não inicia com dados que outra versão principal criou, então uma nova imagem não basta: os dados passam por um dump e uma restauração, que o `npm run upgrade-postgres` faz. Faça backup primeiro, depois execute-o na pasta `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Ele para o OneUptime, faz um dump do banco de dados com o PostgreSQL 15 na pasta de backups, inicia o PostgreSQL 17 num novo volume, `oneuptime_postgres-17`, restaura o dump nele e conta as linhas de cada tabela dos dois lados. Quando batem, ele define `POSTGRES_VERSION=17` e `POSTGRES_VOLUME=postgres-17` no `config.env` e inicia o OneUptime no PostgreSQL 17. Quando um passo falha, ele remove o novo volume e inicia o OneUptime de novo no PostgreSQL 15 e no volume `oneuptime_postgres`, que guardam seus dados como antes.

- O OneUptime fica fora do ar enquanto ele roda, pelo tempo que o dump e a restauração levarem.
- O disco precisa de espaço para o dump e para uma segunda cópia do banco de dados.
- Num servidor sem acesso ao Docker Hub, carregue primeiro a imagem `postgres:17` com `docker load`.
- Com um PostgreSQL próprio (`DATABASE_HOST`), ele não muda nada: atualize o seu como o provedor dele descreve.
- O início rápido independente não tem `npm run upgrade-postgres`: o `compose.quickstart.yml` roda o PostgreSQL 15.

O volume `oneuptime_postgres` e o dump ficam. Quando o OneUptime estiver funcionando no PostgreSQL 17, remova o volume com `docker volume rm oneuptime_postgres`. Depois da mudança, voltar para uma versão anterior ao `POSTGRES_VERSION`, com `npm run rollback` ou `ONEUPTIME_UPDATE_TO`, para sem mudar nada: essa versão iniciaria o PostgreSQL 15 no volume antigo, sem o que foi gravado desde então.

## Desinstalar o OneUptime

Pare o OneUptime e remova os contêineres e a rede dele:

```bash
npm run down
```

Seus dados ficam nos volumes `oneuptime_postgres` e `oneuptime_clickhouse`, e a pasta `oneuptime` mantém o `config.env` e seus backups. Para apagar também os dados:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Depois apague a pasta `oneuptime`.

> [!CAUTION]
> `--volumes` apaga para sempre cada monitor, incidente, usuário e toda a telemetria. Faça backup primeiro se você puder precisar de algo disso.

Depois do `npm run upgrade-postgres`, os dados do PostgreSQL ficam no volume `oneuptime_postgres-17`, e o `oneuptime_postgres` mantém os dados de antes da mudança até você removê-lo.

## Operar o início rápido independente

Estes passos são para o [início rápido independente](#início-rápido-independente-sem-clonar-sem-nodejs). Execute-os na pasta que contém o `compose.quickstart.yml`. Para pará-lo, execute `docker compose -f compose.quickstart.yml down`: os dados dele ficam nos volumes, a menos que você adicione `--volumes`, que os apaga para sempre.

### Atualizar o início rápido

Faça backup primeiro. Depois baixe os dois arquivos de novo para a mesma pasta, onde o seu `.env` fica, baixe as imagens novas e inicie-as:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Baixe o arquivo toda vez: ele traz as configurações de cada versão e os padrões delas, de que as imagens novas precisam. Antes de passar para uma nova versão principal, leia [Atualização](/docs/installation/upgrading).

O novo arquivo também traz cada padrão que mudou, para cada configuração que o seu `.env` omite, sem os avisos que o `npm run update` dá antes: [Configurações cujo padrão mudou](/docs/installation/upgrading#configurações-cujo-padrão-mudou) os lista. Se o seu `.env` aponta o início rápido para um PostgreSQL seu por TLS, o OneUptime verifica o certificado do banco de dados a partir da versão seguinte à 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` é `true`), e não se conecta quando ele não passa na verificação. Antes de atualizar, coloque a CA que o assinou em `DATABASE_SSL_CA`, no `.env`, a menos que uma CA pública o tenha assinado, ou defina ali `DATABASE_SSL_REJECT_UNAUTHORIZED=false` para se conectar sem verificá-lo, como antes.

As migrações de banco de dados da nova versão rodam quando o app inicia: o `up -d` espera até 20 minutos por elas, e inicia `ingress`, `probe-1` e `global-runner` quando o app está pronto. Se ele parar com `dependency failed to start` enquanto `docker compose -f compose.quickstart.yml logs app` ainda diz `Still applying`, deixe a migração terminar, depois execute `docker compose -f compose.quickstart.yml up -d` de novo.

Até a 18.7, o início rápido rodava um Valkey, que guardava as tarefas na fila e as aprovações de workflows que ninguém tinha respondido ainda. A nova versão não precisa de nenhum. Quando você atualiza a partir de lá, ela assume sozinha o que o Valkey antigo ainda guarda, e o `up -d` deixa esse contêiner rodando para isso. Uma hora depois, remova o contêiner:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Para rodar mesmo assim um Valkey com o início rápido, defina `COMPOSE_PROFILES=ha` e `VALKEY_HOST=valkey` no `.env`, ou `COMPOSE_PROFILES=clamav,ha` se você também roda o ClamAV. Ele não guarda nada em disco, então, quando reinicia, os contadores dos limites de taxa começam de novo. Defina ali também `VALKEY_APPEND_ONLY=yes` para mantê-los no volume `valkey` dele. O ClamAV incluído só inicia quando o `.env` tem `COMPOSE_PROFILES=clamav`, e o OneUptime verifica os uploads com ele quando `CLAMAV_HOST=clamav` também está lá.

O novo arquivo também monta a pasta `certs` ao lado dele no ingress, e o arquivo que `TRUSTED_CA_CERTIFICATES_FILE` indica no app, no ingress, na sonda, no Runner global e no doctor, como faz a instalação completa: seu próprio certificado e sua própria autoridade certificadora funcionam a partir do `.env`. O Docker cria a pasta `certs`, vazia, se ela não existir. Se o seu `.env` já define `TRUSTED_CA_CERTIFICATES_FILE`, que antes não chegava a nenhum contêiner, coloque esse arquivo no lugar antes de atualizar: enquanto ele não existir, o `up -d` para com a mensagem do Docker `bind source path does not exist` antes de substituir qualquer contêiner.

### Fazer backup do início rápido

O PostgreSQL guarda tudo o que você configura. O início rápido guarda as chaves dele nos volumes `server-secrets` e `agent-secrets`: `ENCRYPTION_SECRET`, que criptografa as senhas que o OneUptime armazena, como a do seu servidor SMTP, a senha do banco de dados e a chave da sonda. Faça backup do banco de dados e das chaves juntos, com o seu `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Quem tiver o `oneuptime-secrets.tar` pode ler o que o dump contém: guarde os dois fora do servidor, onde só você possa lê-los. A telemetria do ClickHouse não está neles. Faça backup todos os dias, com o cron por exemplo, e depois confirme **Este servidor tem backup** em Configuração do servidor no Admin Dashboard.

### Restaurar o início rápido

Restaure em um início rápido que nunca foi iniciado: em uma pasta em outro servidor, ou em uma pasta com outro nome neste, já que o Docker Compose dá aos volumes o nome da pasta. Coloque nela os dois arquivos como em [Início rápido independente](#início-rápido-independente-sem-clonar-sem-nodejs), com o seu `.env`, `oneuptime.dump` e `oneuptime-secrets.tar`, e execute:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

As chaves voltam antes de o PostgreSQL ser criado, então ele é criado com a senha antiga do banco de dados, e o OneUptime lê o que o servidor antigo criptografou, incluindo a sua senha SMTP. Um backup é restaurado na versão do OneUptime que o fez, ou em uma mais nova. Para restaurar em um início rápido que já foi iniciado, apague primeiro os dados dele com `docker compose -f compose.quickstart.yml down --volumes`.

## Verificar a sua instalação

Quando algo não funcionar, execute o doctor na pasta `oneuptime`:

```bash
npm run doctor
```

Ele lista o que está errado, o mais grave primeiro, cada linha com a correção exata, e termina com **Everything looks right.** ou com o número de coisas a corrigir. Ele verifica cada contêiner e mostra as últimas linhas do log dos que não estão rodando, o `config.env`, se o `HOST` chega a este servidor e se um proxy à frente dele repassa o nome do host e o `X-Forwarded-Proto`, o certificado quando `PROVISION_SSL` está ativado e o espaço livre em disco. Também pergunta ao OneUptime o que ele vê de si mesmo: PostgreSQL, ClickHouse e Valkey, as migrações, as filas, a telemetria que ele aceitou e depois perdeu e os períodos em que não estava recebendo no último dia, a telemetria que ele recusa agora porque o buffer dele em disco, ou a memória do Valkey, está quase cheio, se os relógios do PostgreSQL, do ClickHouse e do Valkey concordam com o dele, a versão e as etapas de configuração do servidor, como e-mail e sondas. Uma verificação do OneUptime que não pôde rodar nunca conta como aprovada: uma cuja própria leitura falhou, como uma consulta que estourou o tempo, é marcada com ! e o motivo, e enquanto alguma não puder rodar, o doctor termina com quantas das verificações do servidor não encontraram nada e quantas não puderam rodar, nunca com **Everything looks right.** Cada uma dessas verificações tem alguns segundos, para que o OneUptime responda dentro dos 10 que o doctor espera: um banco de dados que aceita conexões mas não responde a tempo é marcado com ✗ como lento demais, e uma verificação que estourou o tempo é marcada com ! como uma que não pôde rodar. Quando o OneUptime não responde ao doctor de jeito nenhum, como quando um banco de dados trava, isso também é marcado com ✗, com o comando que mostra o log do app. Linhas marcadas com • são úteis de saber, mas não são falhas, e não entram na contagem: quais produtos estão desativados neste servidor e onde isso foi definido, e as verificações que não puderam rodar porque um banco de dados de que precisam não responde. Um nome em `SERVER_PRODUCTS` que o OneUptime não conhece é marcado com ! para você conferir. O `npm start` termina com as mesmas verificações e diz apenas o que precisa de atenção. O doctor também avisa quando o Docker não inicia no boot, de modo que o OneUptime não voltaria depois de uma reinicialização, e marca com • um servidor em que não consegue saber.

Quando uma inicialização falha, porque o Docker Compose não conseguiu iniciar um contêiner ou o OneUptime não respondeu a tempo, o `npm start` executa o doctor antes de parar: a última coisa na tela é o que está errado, com a correção. Ele ainda termina com um erro, então um script que executa `npm start` também para. O `npm run update` termina com `npm start`, então o mesmo vale para uma atualização.

Quando o OneUptime não está pronto, o doctor pergunta ao app o que ele vê de si mesmo de dentro do contêiner dele, para que a resposta não dependa do ingress. Quando o app não está rodando, ele verifica cada banco de dados a partir do próprio contêiner do banco: se o PostgreSQL aceita o `DATABASE_PASSWORD` do `config.env`, e se não, por quê, se o Valkey responde e quão cheio está, e se o ClickHouse responde.

O espaço livre em disco é verificado onde o Docker guarda as imagens e, de dentro do contêiner de cada banco de dados, no disco em que fica o volume dele, então um volume em outro disco e a máquina virtual do Docker Desktop também são verificados. Quando um disco está quase cheio, a correção é o `npm run cleanup`, que remove as imagens de versões anteriores do OneUptime que nenhum contêiner usa, e nunca um volume.

Um serviço que roda agora pode ter parado e iniciado de novo durante a noite. Quando um contêiner reiniciou nas últimas 24 horas, o doctor diz quantas vezes, quando ele iniciou pela última vez e como terminou a última execução, com as linhas que ele imprimiu no minuto anterior. Quando ele foi encerrado por falta de memória, o doctor indica a configuração do `config.env` que dimensiona a memória dele. Um serviço que usa mais de 90% do limite de memória do contêiner também merece atenção, antes de ser encerrado.

Os próprios serviços do OneUptime - o app, as sondas, o runner e o ingress - devem rodar todos a mesma versão. Quando não rodam, como uma sonda que ficou na imagem de antes do `npm run pull`, ou um `docker-compose.override.yml` que dá a um serviço uma imagem própria, o doctor lista a imagem, a versão e o ID da imagem que cada um roda, e diz se o `npm start` os acerta. Ele também avisa quando o Docker Compose iniciaria um deles numa imagem diferente da que ele roda: uma baixada depois que ele iniciou, ou outro `APP_TAG` no `config.env`.

Para ver também os erros recentes de cada serviço, cada um com o nome do serviço:

```bash
npm run doctor -- --logs
```

Ele mostra os erros da última hora, cada um com o horário. Para ler mais para trás, acrescente até quando, como `--since 6h` ou `--since 2d`, ou uma data, como `--since 2026-12-01`. Uma mensagem de erro do OneUptime que dá uma referência indica o comando que a encontra, com a referência já preenchida. Ele imprime cada linha que cita a referência, com as linhas que o serviço dela registrou logo antes e logo depois, das últimas 24 horas, a menos que `--since` diga outra coisa:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Para deixar o doctor fazer as correções que ele pode fazer com segurança, execute-o com `--fix`:

```bash
npm run doctor -- --fix
```

Primeiro ele corrige o `config.env` como o `npm start` faria: uma chave ou senha de armazenamento de dados que ainda está no valor de exemplo do `config.example.env` recebe um valor aleatório próprio. Ele mantém o arquivo antigo como `config.env.bak-<date>-<time>` e grava o novo inteiro ou nada, então um disco cheio nunca o deixa gravado pela metade. Depois das verificações, ele indica cada uma das outras correções que pode fazer, com o comando dela, e só a faz quando você responde sim:

- iniciar um serviço que parou, ou que não tem contêiner;
- recriar os serviços que usam um valor que ele mudou no `config.env`;
- apontar as sondas incluídas para o ingress, quando elas chamam uma porta em que ele não está publicado;
- quando um disco está quase cheio, remover as imagens de versões anteriores do OneUptime que nenhum contêiner usa.

Num script, `npm run doctor -- --fix --yes` faz todas elas sem perguntar. O `--fix` nunca muda `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` nem `SERVER_PRODUCTS`, nunca remove um volume nem qualquer dado, nunca executa, pula ou desfaz uma migração, nunca leva o OneUptime para uma versão mais antiga e nunca muda para o perfil de pouca RAM nem sai dele. Para esses casos, ele diz o que fazer.

Ele termina com o código `1` quando algo marcado com ✗ precisa de correção, para que um script possa executá-lo. O Admin Dashboard mostra o que o OneUptime vê de si mesmo no topo de **Integridade do OneUptime**, e no Kubernetes o `HelmChart/Public/diagnose.sh` o imprime e depois verifica o endereço que as pessoas abrem e o certificado dele. Cada linha que o OneUptime grava nos logs começa com o horário em que foi gravada, em UTC, e o nível dela. Uma linha gravada enquanto ele responde a uma requisição também leva a referência dessa requisição, a que uma mensagem de erro mostra à pessoa cuja requisição falhou: procure-a nos logs para encontrar todas as linhas dessa requisição.

### Ler o resultado num script

Para um script, uma verificação agendada ou um chamado de suporte, o doctor imprime a execução como um único documento JSON, e termina com o mesmo código com que terminaria sem ele:

```bash
npm run --silent doctor -- --json
```

O `--silent` tira da saída as primeiras linhas do próprio npm. O documento segue o `Scripts/Install/DoctorReport.schema.json` da pasta `oneuptime`:

| Campo | O que contém |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` para o `diagnose.sh` no Kubernetes, ou `quickstart-doctor` para o doctor do início rápido independente. |
| `version` | A versão que o OneUptime disse que roda, ou `null` quando ele não respondeu. |
| `checkedAt` | Quando o doctor rodou, em UTC. |
| `target` | O que ele verificou: `kind` (`docker-compose`, `docker-compose-quickstart` ou `kubernetes`), com a pasta e o `HOST`, ou o contexto, o namespace, a release e o host. |
| `findings` | Cada descoberta: o `id`, o `level` (`fix`, `warn`, `note` ou `ok`), o `source` (`server` para o que o OneUptime encontrou de si mesmo, `host` para as verificações do próprio doctor), o `component`, o `title`, o `fix` (ou `null`) e os `details` dela. |
| `skipped` | Cada verificação que não pôde rodar, com o motivo: o `id`, o `source`, o `component`, o `title` e o `fix` dela. |
| `summary` | A linha com que o doctor termina. |
| `exitCode` | `0`, `1` ou `2`: o código com que ele termina. |

O `id` de cada descoberta, como `disk-low` ou `setup-email`, continua o mesmo de uma versão para outra, digam o que disserem as palavras dela, então compare por ele, nunca pelo `title`. As descobertas do próprio OneUptime mantêm o id que o OneUptime lhes dá. Enquanto `schemaVersion` for `1`, campos e ids podem ser acrescentados, e nenhum é renomeado ou removido.

Para um job do cron que só deve mandar e-mail quando algo está errado:

```bash
npm run --silent doctor -- --quiet
```

Ele não imprime nada quando está tudo bem, e caso contrário o que precisa de atenção, o mais grave primeiro, cada um com a correção. O `--fix` não roda com `--json` ou `--quiet`, porque pergunta antes de cada correção, nem o `--bundle`, cujo arquivo contém o relatório que eles não imprimem. No Kubernetes, `diagnose.sh --json` e `diagnose.sh --quiet` fazem o mesmo, e no início rápido independente o doctor dele também, com `-T` para que o Docker Compose não lhe dê um terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Monitorar o OneUptime de fora

O OneUptime avisa os administradores mestres quando o e-mail, as sondas ou os bancos de dados dele falham, mas avisa de dentro. Quando o servidor para, ou o PostgreSQL, o Valkey ou os workers em segundo plano param, nada dentro dele consegue avisar ninguém. Por isso, monitore-o também de outro lugar: do OneUptime Cloud, de um segundo OneUptime ou de qualquer serviço de uptime.

### Enviar um heartbeat

Um heartbeat é uma requisição que o OneUptime envia a cada minuto enquanto está bem: o PostgreSQL, o ClickHouse e o Valkey respondem, e um servidor pega os trabalhos em segundo plano. Quando qualquer um deles para, as requisições também param, e quem as monitora é avisado.

1. No OneUptime Cloud ou em outro OneUptime, [crie um monitor de requisições recebidas](/docs/monitor/incoming-request-monitor#criar-um-monitor-de-requisições-recebidas) que fique offline quando nenhuma requisição chega, como em [Alertar quando os pings param](/docs/monitor/incoming-request-monitor#marcar-como-offline-se-não-houver-heartbeat-em-10-minutos-um-interruptor-de-homem-morto). Copie a URL de heartbeat dele.
2. Coloque a URL no `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Execute `npm start`.

No início rápido independente, coloque a mesma linha no arquivo `.env` ao lado do `compose.quickstart.yml` e execute `docker compose -f compose.quickstart.yml up -d` de novo.

Cada requisição é um POST da versão do OneUptime que o servidor roda, e nada mais. O topo de **Integridade do OneUptime** no Admin Dashboard mostra quando a última foi enviada e o que a URL respondeu. Com `SELF_HEARTBEAT_URL` vazio, o OneUptime não envia nenhuma.

Se o projeto do monitor [exige um segredo em toda requisição](/docs/monitor/incoming-request-monitor#exigir-um-segredo-em-toda-requisição), ou se outro serviço pede um token bearer, defina também esse segredo:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Cada requisição então o leva, como `Authorization: Bearer`, e nenhum outro endereço o recebe. Sem segredo, ou com um errado, um projeto assim responde `401`, e **Integridade do OneUptime** avisa.

### Verificar o endereço dele

`https://<HOST>/status/health` responde `200` enquanto nada em **Integridade do OneUptime** precisa de correção, e `503` enquanto algo precisa, ou enquanto o OneUptime não consegue saber. Ele não exige login, então não diz mais do que `ok`, `degraded` ou `unknown`. Aponte um monitor HTTP para ele. Para monitorar uma parte de cada vez:

| Endereço | Responde `200` enquanto |
| --- | --- |
| `/status/health` | Nada em **Integridade do OneUptime** precisa de correção. |
| `/status/ready` | O app está pronto e alcança o PostgreSQL. |
| `/status/database` | O PostgreSQL responde. |
| `/status/global-cache` | O Valkey responde, ou o OneUptime roda sem ele. |
| `/status/analytics-database` | O ClickHouse responde. |

Um endereço só responde enquanto o servidor responde: quando o servidor inteiro está fora do ar, só o silêncio do heartbeat diz isso. Use os dois.

Os trabalhos em segundo plano do OneUptime verificam o que ele vê de si mesmo a cada 5 minutos, e guardam o que encontram por 90 dias. **Integridade do OneUptime** mostra a última verificação, com desde quando cada problema existe e o que se resolveu nas últimas 24 horas, e a página Histórico dela mostra os últimos 30 dias: quando cada problema começou, quando se resolveu e, de cada dia, a parte das verificações que não encontraram nada a corrigir. O Histórico também mostra o que mudou no servidor: cada processo `app` ou `worker` que iniciou, com a versão que roda, cada mudança de versão, cada execução de migração e cada vez que as configurações do servidor foram salvas, com os nomes das configurações e quem as salvou, nunca os valores. Um problema que começou até 2 horas depois de uma mudança de versão, de uma mudança de configurações ou de uma execução de migração aparece junto com ela. Se a última verificação tiver mais de 15 minutos, as duas páginas dizem isso: verifique se o serviço `app`, ou o serviço `worker` da sobreposição de escala, está rodando. Verificar novamente na página, `npm run doctor` e `diagnose.sh` sempre verificam na hora.

Ao iniciar, o app espera pelo PostgreSQL até que ele responda, em vez de reiniciar. O ClickHouse e, quando usa um, o Valkey têm alguns segundos para responder. Depois ele inicia sem eles: os monitores, os incidentes e os acionamentos de plantão continuam, e `/status/ready` e **Integridade do OneUptime** dizem qual está faltando. A cada nova tentativa, o log dele diz por qual está esperando, por quê e o que verificar. O doctor mostra a mesma causa:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Corrija o que a linha indica e depois execute `npm start`. Para que o app pare após um tempo, defina `DATASTORE_BOOT_WAIT_TIMEOUT_MS` no `config.env` com esse tempo em milissegundos.

Um erro que o código do app não trata (um panic) encerra a requisição ou a tarefa em que ocorreu, e o app continua funcionando: a requisição é respondida com um erro, e a tarefa é tentada de novo como qualquer tarefa que falhou. Só quando o erro encerra uma parte da qual o app não pode prescindir, como a que pega as tarefas na fila, o app termina o que puder em até 10 segundos e sai com o código 1, e o Docker o inicia de novo. O log dele tem uma linha com `panicked at` que diz em que parte do código o erro ocorreu. `npm run doctor -- --logs` mostra essa linha.

## Solução de problemas

Comece com `npm run doctor`: ele aponta a maioria dos problemas abaixo, com a correção.

Quando pedir ajuda, numa issue do GitHub ou em [oneuptime.com/support](https://oneuptime.com/support), anexe o único arquivo que o `npm run doctor -- --bundle` grava na pasta `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Ele contém o que o doctor diz, o `docker compose ps`, o estado de cada contêiner segundo o `docker inspect`, as últimas 1.000 linhas do log de cada serviço, o `config.env` com o valor de cada segredo substituído por `[redacted]`, e as versões do OneUptime, do Docker e das imagens; quando o OneUptime responde, também o pacote de suporte e as verificações dele. Ele é gravado também enquanto o OneUptime está fora do ar, só você pode lê-lo, e ele não é enviado a lugar nenhum: você mesmo o anexa. Os logs ainda podem citar os seus usuários e o que eles monitoram, então leia-o antes de compartilhá-lo.

:::details O npm start para antes de iniciar o OneUptime
O `npm start` verifica primeiro o servidor e para diante de qualquer coisa que impediria o OneUptime de funcionar: falta o Docker ou o plugin do Compose, o Docker está parado ou fora do alcance do seu usuário, outro programa ocupa uma porta, ou o `HOST` é um endereço que nenhum navegador consegue abrir. Cada linha marcada com ✗ diz o que mudar. Corrija e execute `npm start` de novo. Se uma verificação estiver errada sobre o seu servidor, inicie sem as verificações:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details O Docker diz "permission denied" quando você executa npm start
Seu usuário não consegue acessar o daemon do Docker. Adicione-o ao grupo `docker` e depois saia e entre de novo:

```bash
sudo usermod -aG docker $USER
```
:::

:::details O ingress não inicia porque a porta 80 ou 443 está em uso
Outro programa no servidor, muitas vezes um servidor web, ocupa a porta. O `npm start` verifica as portas antes de iniciar qualquer coisa, e cita o contêiner que ocupa uma delas quando é o Docker que o executa. Pare esse programa, ou mova o ingress para outras portas e coloque o programa na frente do OneUptime, como descrito em [Usar seu próprio proxy reverso](#usar-seu-próprio-proxy-reverso).
:::

:::details O npm start termina com "Maximum retries reached"
O `npm start` executa o doctor quando termina assim, e imprime o que ele encontra abaixo da mensagem: o serviço que não está pronto, as últimas linhas do log dele e a correção. Para executá-lo de novo, na pasta `oneuptime`:

```bash
npm run doctor
```

A verificação que encerra o `npm start` desistiu antes de o OneUptime responder. A primeira inicialização pode demorar mais do que a verificação espera, enquanto as imagens são baixadas e os bancos de dados são criados. Uma atualização também pode demorar, enquanto as migrações de banco de dados rodam: o log do app diz qual está rodando, a cada 30 segundos enquanto uma demora, e se ela espera por um bloqueio. Deixe-a terminar, pois reiniciar o OneUptime desfaz a migração em andamento e a próxima inicialização a executa de novo. Veja o que está em execução e leia os logs:

```bash
npm run ps
npm run logs
```

Quando todos os contêineres estiverem em execução, rode a verificação de novo com `npm run status-check`. Ela verifica o ingress onde o `ONEUPTIME_HTTP_PORT` o publica, com endereço e porta, como `127.0.0.1:8080`, e com o nome de host `localhost`, como faria um navegador no servidor. Com `PROVISION_SSL=true`, ela também verifica o `HOST` por HTTPS, onde o `STATUS_PAGE_HTTPS_PORT` publica o ingress.
:::

:::details O navegador mostra "O OneUptime não está configurado para este endereço"
Você abriu o OneUptime em um endereço diferente do `HOST` dele, como o endereço IP do servidor enquanto o `HOST` ainda é `localhost`. A página mostra a linha `HOST` do endereço que você abriu, com um botão que a copia: coloque essa linha no `config.env` e depois execute `npm start`. Se você abriu o endereço do `HOST` e a página diz que o seu proxy não o passou, configure o proxy para repassar o nome de host que o navegador pediu: o Caddy faz isso por padrão, o Nginx com `proxy_set_header Host $host;` e o Apache com `ProxyPreserveHost On`.
:::

:::details Algumas páginas carregam, mas as atualizações ao vivo ou os uploads falham
Abra o OneUptime no endereço que está em `HOST`. O ingress encaminha as requisições pelo nome de host: só `HOST` e `localhost` alcançam o aplicativo inteiro, e qualquer outro nome, como o endereço IP do servidor, é tratado como domínio de página de status. Defina `HOST` com o nome que as pessoas usam e depois execute `npm start`.
:::

:::details O cadastro ou o login falha com "Page not found"
A página de cadastro carrega, mas o cadastro falha com `Page not found - /identity/signup` e o login com `Page not found - /identity/login`. A requisição chegou ao OneUptime com um nome de host diferente de `HOST`, então o ingress a encaminhou como o domínio próprio de uma página de status, onde o cadastro e o login do próprio OneUptime não são servidos. Verifique as duas coisas:

- `HOST` é o endereço que as pessoas abrem, com a porta, se usarem uma, como `oneuptime.example.com:8080`. Execute `npm start` depois de alterá-lo.
- Um proxy na frente do OneUptime repassa o nome de host que o navegador pediu. O Caddy faz isso por padrão, o Nginx com `proxy_set_header Host $host;` como em [Usar seu próprio proxy reverso](#usar-seu-próprio-proxy-reverso), e o Apache com `ProxyPreserveHost On`.
:::

:::details O navegador avisa sobre o certificado depois que você define PROVISION_SSL
Até o Let's Encrypt emitir o certificado, o ingress serve um certificado autoassinado temporário. Se o aviso continuar por mais de alguns minutos, verifique se:

- `HOST` é um nome de domínio, e não um endereço IP nem `localhost`.
- O registro DNS do domínio aponta para este servidor.
- A porta 80 é acessível pela internet, para que o Let's Encrypt possa validar o domínio.

Quando um pedido falha, o app registra um erro que começa com `CoreSSL:EnsurePrimaryHostCertificate`, seguido, na mesma linha, do motivo dado pelo próprio Let's Encrypt e do que fazer:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details A sonda incluída aparece como Desconectado depois que você mudou a porta do ingress
O Admin Dashboard lista a sonda em **Configurações > Compartilhado com todos os projetos > Sondas globais**. Ela alcança o OneUptime em `GLOBAL_PROBE_1_ONEUPTIME_URL`, que por padrão é `http://localhost` (porta 80). O `npm start` muda essa URL para a porta do ingress enquanto ela aponta para `localhost`. Se você a definiu com outro endereço, ou iniciou o OneUptime com a Docker CLI, defina-a com a nova porta do ingress, por exemplo `http://localhost:8080`, e reinicie o OneUptime.
:::

:::details A Integridade do OneUptime diz que consultas do PostgreSQL esperam por um bloqueio
**Integridade do OneUptime** conta as consultas que esperam há mais de 30 segundos por um bloqueio, e indica a sessão que o mantém: o ID do processo, a aplicação, o usuário, o endereço e o estado dela, como `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Cinco esperas assim são algo a corrigir, e uma que espera há mais de 5 minutos merece atenção. Uma espera por um dos bloqueios consultivos (advisory locks) do próprio OneUptime nunca conta: uma réplica espera por um enquanto outra executa as migrações, e as gravações sujeitas aos limites de um projeto se revezam de propósito.

A causa mais comum é uma sessão deixada numa transação, como um `psql` deixado aberto depois de `BEGIN`. Encerre-a com o ID do processo que a descoberta indica. A transação aberta dela é desfeita:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Nunca encerre uma sessão que executa uma migração: a descoberta diz quando a sessão que mantém o bloqueio executa uma das migrações do OneUptime, e as consultas continuam quando ela termina.
:::

:::details A Integridade do OneUptime diz que uma transação do PostgreSQL está aberta há horas
As próprias sessões do OneUptime não conseguem manter uma transação aberta por muito tempo. Outro cliente do banco de dados dele consegue: um `psql` deixado aberto depois de `BEGIN`, um `pg_dump` longo, uma ferramenta de relatórios, uma transação preparada que ninguém confirmou, ou um slot de replicação cujo standby ou consumidor ficou para trás. O vacuum não consegue remover uma linha que uma transação assim ainda possa ver, então as tabelas e os índices delas crescem e as consultas ficam mais lentas.

**Integridade do OneUptime** indica o que mantém uma transação aberta há mais de uma hora: a sessão, com o ID do processo, a aplicação, o usuário, o endereço e o estado; a transação preparada, com o gid dela; ou o slot de replicação. Passadas 6 horas, ou quando ela atrasa o vacuum em mais de 100 milhões de IDs de transação, é algo a corrigir. Um backup ou uma restauração, como o `pg_dump` do `npm run backup`, é identificado como tal: deixe-o terminar, a menos que esteja travado. Nunca encerre uma sessão que executa uma migração do OneUptime.

Encerre uma sessão com o ID do processo que a descoberta indica. A transação aberta dela é desfeita:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

A Integridade do OneUptime também indica uma tabela com mais de um milhão de linhas mortas, mais de um quinto das linhas vivas dela, que o vacuum não limpa há um dia. Quando nada mais estiver atrasando o vacuum, execute o vacuum na tabela que a descoberta indica:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Se acontecer de novo, verifique se o autovacuum está ativado, no PostgreSQL e nessa tabela.
:::

:::details A Integridade do OneUptime diz que o PostgreSQL, o ClickHouse ou o Valkey não responde
**Integridade do OneUptime** diz por quê, com a primeira linha do erro: a conexão foi recusada, o nome do host não resolve, o TLS falhou, a autenticação falhou, o banco de dados não existe, o armazenamento de dados já tem todos os clientes que permite, ele ainda está iniciando, ou não consegue gravar no disco. A correção indica as configurações do `config.env` a mudar, como `DATABASE_PASSWORD` para uma senha errada do PostgreSQL, e depois `npm start`. Uma senha ou uma string de conexão no erro nunca é mostrada.

O PostgreSQL pode responder enquanto as consultas do OneUptime falham: todas as conexões do pool do próprio OneUptime estão ocupadas, por consultas lentas ou bloqueadas, então cada consulta espera por uma e falha. A Integridade do OneUptime então abre uma conexão própria, fora do pool, e diz que o pool está cheio enquanto o PostgreSQL responde. As esperas por bloqueio e as transações longas do PostgreSQL que ela mostra indicam as sessões que atrapalham: encerre essas primeiro. Um pool que estava cheio quando a verificação começou e quando terminou, com consultas esperando, merece atenção mesmo enquanto as consultas dele ainda passam.

O pool de cada contêiner tem `DATABASE_MAX_OPEN_CONNECTIONS` conexões, 50 por padrão. Se o OneUptime precisar de mais, aumente-o no `config.env` dentro do `max_connections` do PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, 500 por padrão), com espaço para o pool de cada contêiner, depois execute `npm start`.
:::

:::details O disco do PostgreSQL está enchendo
O PostgreSQL incluído guarda os dados no volume `postgres`, no próprio disco do servidor, que a verificação de disco do ClickHouse já acompanha. Quando o PostgreSQL tem um disco próprio, defina `POSTGRES_VOLUME_SIZE_BYTES` no `config.env` com o tamanho dele (`500G`, `500Gi` ou bytes) e execute `npm start`: **Integridade do OneUptime** passa a dizer quão cheio ele está, contando todos os bancos de dados e o WAL, o que merece atenção a partir de 80% de uso e é algo a corrigir a partir de 90%, e **Integridade > Capacidade** também manda e-mail aos administradores mestres. Defina de novo quando aumentar o disco.

Um slot de replicação que nada usa - um standby que foi removido, uma ferramenta de backup ou de captura de alterações de dados (change data capture) que parou - mantém todos os segmentos de WAL desde a última vez que foi usado. A Integridade do OneUptime indica um que mantém mais de 1 GB, com o comando que o remove. Remova-o só quando nada mais precisar dele:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Quando o PostgreSQL recusa uma gravação porque o disco está cheio, a Integridade do OneUptime diz isso por 10 minutos depois da última, com ou sem o tamanho definido, e, quando o PostgreSQL não responde mais, diz que o disco o parou.
:::

:::details Você precisa das linhas DEBUG de um serviço
No Admin Dashboard, abra **Integridade do OneUptime > Registros de diagnóstico** e aumente o nível de log de um serviço: o app, o worker (e com ele os workers críticos), o gravador de telemetria, as sondas globais ou o Runner global. Escolha um nível e por quanto tempo: 15 minutos, 1 hora ou 4 horas. Nada reinicia, então o que você está depurando fica como está. O app, o worker e o gravador de telemetria passam a registrar nesse nível em até 10 segundos; as sondas incluídas e o Runner global, a partir do próximo check-in, em até um minuto. Cada um volta sozinho ao `LOG_LEVEL` quando o tempo acaba, ou quando você escolhe **Voltar ao LOG_LEVEL agora**. **Log de integridade** registra quem aumentou qual nível e quando ele voltou. Linhas DEBUG podem conter dados sensíveis, então aumente o nível só pelo tempo de que precisar.

Para manter um serviço num nível próprio, defina a variável dele no `config.env` e execute `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` ou `GLOBAL_RUNNER_LOG_LEVEL` e, com `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` e `TELEMETRY_WRITER_LOG_LEVEL`. Vazia, cada uma segue o `LOG_LEVEL`.
:::

:::details Uma mensagem de erro dá uma referência
A referência, como `1a2b3c4d`, é o início do id da requisição que falhou, e a resposta do OneUptime a essa requisição traz o id inteiro no cabeçalho `X-Request-Id`. O ingress e o app gravam o id nas linhas deles sobre a requisição: o ingress no fim da linha de acesso, como `req=` seguido do id, e o app depois do horário e do nível de cada linha que grava enquanto responde, como `[ref 1a2b3c4d]`. Sobre uma requisição que falhou, o app grava também uma linha que diz qual requisição era e o que deu errado, então uma busca pela referência nos dois logs mostra o que falhou e por quê:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Com `LOG_FORMAT=json`, cada linha do app traz a referência no campo `reference`, e o id inteiro em `requestId`.

Um proxy na frente do OneUptime pode enviar um id próprio em `X-Request-Id`, para que os logs dele citem a mesma requisição. O OneUptime mantém um id que começa com oito dígitos hexadecimais e continua com até 120 letras, dígitos, pontos, hifens, sublinhados ou dois-pontos, como um UUID, e substitui qualquer outro id por um próprio.
:::

## Próximos passos

:::cards
- [Terminar de configurar o servidor](/docs/installation/self-hosting-guide#terminar-de-configurar-o-servidor): O e-mail, depois SMS e chamadas, cada um com um teste.
- [Início rápido](/docs/introduction/quickstart): Seu primeiro monitor, sua primeira política de plantão e sua primeira página de status.
- [Atualizar o OneUptime para uma nova versão](/docs/installation/upgrading): O que cada versão principal exige de você.
- [Arquitetura auto-hospedada](/docs/self-hosted/architecture): Como os componentes se encaixam.
:::
