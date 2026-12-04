# Docker Compose

Execute uma instância completa e gratuita do OneUptime em um único servidor Linux com o Docker Compose. Esta página leva você de um servidor recém-criado a uma instância em funcionamento e depois trata de HTTPS, do reforço para produção, de backups, de atualizações e da remoção. Para trabalhar no próprio código do OneUptime, veja [Desenvolvimento local](/docs/installation/local-development).

:::cards
- [Instalar o OneUptime](#instalar-o-oneuptime): De um servidor recém-criado à sua primeira conta, em cinco passos.
- [Configurar HTTPS](#configurar-https): Deixe o OneUptime obter um certificado ou coloque seu próprio proxy na frente.
- [Checklist de produção](#checklist-de-produção): O que resolver antes que chegue o tráfego real.
- [Atualizar o OneUptime](#atualizar-o-oneuptime): Passe para a versão mais recente.
:::

## Como funciona

O Docker Compose executa cada parte do OneUptime como um contêiner no seu servidor. Todo o tráfego entra pelo contêiner `ingress`, que o encaminha para o `app`. O app guarda os dados no PostgreSQL, no ClickHouse e no Valkey. Uma sonda incluída executa as verificações dos seus monitores e envia os resultados pelo ingress.

```mermaid title="A implantação com Docker Compose"
flowchart TB
    Users["Usuários<br/>e agentes"]
    Proxy["Seu proxy<br/>reverso,<br/>opcional"]
    Targets["Sites que<br/>você monitora"]
    subgraph Server["Seu servidor"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Armazenamentos de dados"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"sem proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | O Runner global incluído, que executa as etapas JavaScript dos runbooks e as correções de código da OneUptime AI de todos os projetos. |
| `postgres` | `postgres:15` | Configuração e estado: monitores, incidentes, usuários. Armazenados no volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetria: logs, métricas, traces e exceções. Armazenada no volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache e filas. Não guarda nada em disco, a menos que você defina `VALKEY_APPEND_ONLY=yes`, que mantém os jobs na fila e a telemetria já aceita no volume `valkey` após uma reinicialização. |

> [!NOTE]
> O serviço `valkey` executa o [Valkey](https://valkey.io), o fork com licença BSD do Redis 7.2, configurado pelas configurações `VALKEY_*` do `config.env`. Qualquer servidor que fale o protocolo do Redis funciona — aponte `VALKEY_HOST` para um Redis gerenciado se preferir. Essas configurações se chamavam `REDIS_*` até a 13.0.0; os nomes antigos ainda são lidos, o contêiner ainda responde ao nome de host `redis` e o `npm run update` não os reescreve, então um `config.env` antigo não precisa de alterações.

Para produção em grande escala, ou quando você precisar de alta disponibilidade, use o [chart do Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) no Kubernetes: o Docker Compose executa uma única cópia de cada serviço em um único servidor.

## Requisitos

Escolha o tamanho do servidor pelo que você vai executar nele. A telemetria (logs, métricas, traces) é o que determina memória e disco; veja [Dimensionamento e planejamento de capacidade](/docs/installation/sizing) quando conhecer seus volumes.

| | Recomendado | Mínimo para homelab |
| --- | --- | --- |
| **Memória** | 16 GB | 8 GB |
| **CPU** | 8 núcleos | 4 núcleos |
| **Disco** | 400 GB | 20 GB |
| **Sistema** | Ubuntu 22.04, ou outro Linux baseado em Debian, Ubuntu ou RHEL | O mesmo |
| **Arquitetura** | x86-64 (`amd64`) ou ARM (`arm64`) | A mesma |

O mínimo para homelab serve para uso pessoal e experimental — há quem rode o OneUptime em um Raspberry Pi.

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

Você também precisa de:

- **Docker** com o plugin **Docker Compose v2** (o comando `docker compose`).
- **Git**, para baixar o OneUptime.
- **Node.js e npm**, que executam os scripts `npm start` e `npm run update` que envolvem o Docker Compose.
- **Portas 80 e 443** livres no servidor. A tabela abaixo lista cada porta que o OneUptime usa no host.

| Porta do host | Usada por | Configuração | Para que serve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | O painel, a API, a ingestão de telemetria e a validação do Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS para a sua instância quando o OneUptime gerencia o certificado, e para páginas de status e painéis em domínios personalizados. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permite que o `npm run backup` e o `restore.sh` alcancem o PostgreSQL a partir do próprio servidor. Ela só é publicada em `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | O servidor próprio da sonda. Nada fora do servidor precisa dela. |

Há também um [vídeo passo a passo](https://youtu.be/j1SWmMW2oL4) da instalação.

## Instalar o OneUptime

Em um servidor novo com Ubuntu, Debian ou uma distribuição baseada em RHEL, um único comando pode executar os passos abaixo por você. Ele instala o Docker, o Git e o Node.js se faltarem, clona o branch release em uma pasta `oneuptime`, pergunta o endereço que as pessoas vão usar e executa `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

### Início rápido independente (sem clonar, sem Node.js)

Se você já tem o Docker com o plugin Compose v2 e quer iniciar o OneUptime sem clonar o repositório nem instalar o Node.js no host, baixe o arquivo independente `compose.quickstart.yml` e inicie-o diretamente:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml
docker compose -f compose.quickstart.yml up -d
```

Na primeira inicialização, `init-secrets` gera segredos aleatórios de 256 bits em volumes persistentes do Docker para que reinicializações os reutilizem automaticamente, e a configuração do ClickHouse já vem embutida no arquivo Compose. Para definir um `HOST` personalizado, HTTPS, portas ou seus próprios segredos, coloque um arquivo `.env` padrão ao lado de `compose.quickstart.yml` e execute `docker compose -f compose.quickstart.yml up -d` novamente.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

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
:::

O `npm start` verifica primeiro o servidor: o Docker, a memória, o espaço em disco, as portas que o OneUptime usa e o `HOST`. Ele para diante de qualquer coisa que impediria o OneUptime de funcionar, e diz o que mudar. Depois dá a cada segredo de exemplo do `config.env` um valor aleatório próprio, inicia o OneUptime e espera cada parte responder. A primeira inicialização leva alguns minutos, enquanto o Docker baixa as imagens e o OneUptime cria os bancos de dados. Ele termina com **OneUptime is up!** e o endereço a abrir.

### Crie a primeira conta

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. A primeira conta de uma instância nova passa a ser o administrador principal dela, que pode abrir o Admin Dashboard em `/admin`. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

Qualquer pessoa que consiga acessar a página pode se cadastrar depois de você. Para impedir isso, abra o Admin Dashboard, vá em **Configurações > Autenticação** e desative **Permitir cadastro**. As pessoas que você convidar para um projeto ainda podem criar a conta. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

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
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Mantenha os segredos depois que o OneUptime tiver iniciado. O PostgreSQL só aceita a senha quando cria o banco de dados, e mudar `ENCRYPTION_SECRET` depois torna ilegível todo valor criptografado com o anterior. Por isso o `npm start` define `DATABASE_PASSWORD` e `ENCRYPTION_SECRET` só em uma instalação nova, antes que o PostgreSQL crie o banco de dados.

Com a Docker CLI, substitua você mesmo os segredos de exemplo antes da primeira inicialização:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

O último comando imprime `0`: não sobrou nenhum segredo de exemplo. O laço usa o GNU `sed`, que todo servidor Linux tem.

## Configurar HTTPS

O OneUptime serve HTTP simples até você escolher uma de duas formas de adicionar HTTPS:

| | Deixar o OneUptime obter um certificado | Usar seu próprio proxy reverso |
| --- | --- | --- |
| **O TLS termina em** | No `ingress` do OneUptime, com um certificado gratuito do Let's Encrypt que ele mesmo renova | No seu proxy: Caddy, Nginx ou um balanceador de carga |
| **Você precisa de** | Um nome de domínio público apontando para o servidor, e as portas 80 e 443 acessíveis pela internet | Um proxy e um certificado para o seu domínio |
| **Configurações** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Páginas de status em domínios personalizados** | Funcionam sem configuração extra | Seu proxy também precisa servir esses domínios |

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

`HOST` precisa ser um nome de domínio: o OneUptime não consegue obter um certificado para um endereço IP nem para `localhost`. `npm start` gera automaticamente `LETS_ENCRYPT_ACCOUNT_KEY` quando deixado vazio, e `LETS_ENCRYPT_NOTIFICATION_EMAIL` recebe os avisos de renovação da Let's Encrypt.

#### Reinicie com as novas configurações

```bash
npm start
```

#### Abra sua instância por HTTPS

Abra `https://oneuptime.example.com`. O OneUptime pede o certificado ao iniciar e depois o verifica a cada hora, renovando-o quando faltam menos de 30 dias. Até o primeiro certificado chegar, normalmente em poucos minutos, o ingress serve um certificado autoassinado temporário e o navegador avisa você.
:::

### Usar seu próprio proxy reverso

Estes passos executam o proxy no mesmo servidor que o OneUptime. Se o seu proxy roda em outra máquina, pule o primeiro passo, aponte o proxy para a porta 80 deste servidor e, com o firewall do seu provedor de nuvem, deixe só o proxy alcançar as portas 80 e 443: um visitante que alcança o OneUptime sem passar pelo proxy pode escolher o endereço pelo qual o OneUptime o conta.

:::steps
#### Tire o ingress das portas 80 e 443

O proxy precisa das portas 80 e 443, então mova o ingress para outras portas, publicadas apenas no endereço de loopback `127.0.0.1` deste servidor, para que os visitantes alcancem o OneUptime somente pelo seu proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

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
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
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

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
Os caminhos dos certificados são onde o Certbot coloca um certificado do Let's Encrypt; use os caminhos do seu próprio certificado se ele vier de outro lugar. Verifique o arquivo e recarregue o Nginx com `sudo nginx -t && sudo systemctl reload nginx`.
:::

Os dois enviam `X-Forwarded-Proto`, que avisa o OneUptime de que um visitante veio por HTTPS. Qualquer outro proxy também precisa enviá-lo, senão os cookies de login das páginas de status e dos painéis nos seus domínios personalizados não ficam no HTTPS.

#### Abra sua instância pelo proxy

Abra `https://oneuptime.example.com`. Você deve ver a página de login do OneUptime, servida com o certificado do seu proxy.
:::

> [!NOTE]
> Atrás do seu próprio proxy, envie telemetria por OTLP/HTTP (`/otlp`). OTLP por gRPC só alcança o OneUptime quando o próprio ingress dele termina o TLS (`PROVISION_SSL=true`).

## Endereços dos visitantes

O OneUptime conta cada visitante pelo endereço de onde ele se conecta: os limites de login, os outros limites por endereço e as allowlists de IP das páginas de status e dos dashboards leem esse endereço. Duas configurações precisam de um ajuste para que esse endereço seja o do próprio visitante:

| Configuração | Ajuste |
| --- | --- |
| As pessoas alcançam o OneUptime por IPv6, por exemplo por um registro `AAAA` | IPv6 na rede do OneUptime, no `docker-compose.override.yml` |
| Seu próprio proxy reverso fica na frente do OneUptime | `TRUSTED_PROXY_HOPS=2`, com o ingress publicado em `127.0.0.1` (veja [Usar seu próprio proxy reverso](#usar-seu-próprio-proxy-reverso)) |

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

Quando várias pessoas entram a partir de um mesmo endereço de rede privada, a página **Integridade do OneUptime** do Admin Dashboard avisa, com o ajuste que muda isso.

## Checklist de produção

O Docker Compose executa uma única cópia de cada serviço em um único servidor, o que serve para equipes pequenas e homelabs. Antes de depender dele, passe por esta lista.

| Área | O que fazer |
| --- | --- |
| **Segredos** | Nenhum valor no `config.env` ainda é um `please-change-this-to-random-value`. Veja [Gere segredos aleatórios](#gere-segredos-aleatórios), e [Troque a senha do banco de dados](#troque-a-senha-do-banco-de-dados) para uma instalação que começou com o segredo de exemplo no `DATABASE_PASSWORD`. |
| **HTTPS** | As pessoas acessam o OneUptime por HTTPS e `HTTP_PROTOCOL=https` está definido. Veja [Configurar HTTPS](#configurar-https). |
| **Cadastros** | Assim que sua equipe tiver contas, desative **Permitir cadastro** em **Configurações > Autenticação** no Admin Dashboard. |
| **Links de acesso** | A página de login oferece enviar por e-mail um link que faz a pessoa entrar, e isso precisa de um servidor de e-mail. Se você não quiser isso, desative **Permitir entrar com um link enviado por e-mail** em **Configurações > Autenticação** no Admin Dashboard. Veja [Entrar com um link enviado por e-mail](/docs/introduction/your-account#entrar-com-um-link-enviado-por-e-mail). |
| **Firewall** | Só as portas 80 e 443 (e SSH) estão abertas para a internet. O OneUptime publica a porta 5400 do PostgreSQL só em `127.0.0.1`. Feche qualquer outra porta que você publicar com o firewall do seu provedor de nuvem: as regras do `ufw` não se aplicam às portas que o Docker publica. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Endereços dos visitantes** | A página **Integridade do OneUptime** do Admin Dashboard não avisa que várias pessoas entram a partir de um mesmo endereço. Veja [Endereços dos visitantes](#endereços-dos-visitantes). |
| **Backups** | O PostgreSQL tem backup todos os dias e as cópias saem do servidor. Veja [Backup e restauração](#backup-e-restauração). |
| **E-mail** | Há um servidor de e-mail configurado em **Configurações > Notificações > E-mails** no Admin Dashboard, para que o OneUptime possa enviar convites e notificações. Veja [SMTP](/docs/emails/smtp). |
| **Disco** | O espaço livre é acompanhado. O ClickHouse cresce com a telemetria que você guarda (veja [Dimensionamento e planejamento de capacidade](/docs/installation/sizing)); o log de cada contêiner é limitado a 50 MB (3 arquivos rotacionados). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Atualizações** | O OneUptime é atualizado pelo menos uma vez por semana. As versões saem com frequência. Veja [Atualizar o OneUptime](#atualizar-o-oneuptime). |
| **Alta disponibilidade** | Se precisar, passe para o [chart do Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) no Kubernetes. |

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

O PostgreSQL guarda tudo o que você configura: monitores, incidentes, páginas de status, usuários. O `npm run backup` gera um dump dele em um arquivo na pasta `Backups`. A Enterprise Edition também pode fazer backup do PostgreSQL e do ClickHouse com agendamento, em um armazenamento seu, pelo Admin Dashboard: veja [Backups](/docs/installation/backups).

:::steps
### Dê ao script de backup a senha do banco de dados

Deixe `DATABASE_BACKUP_PASSWORD` vazio no `config.env` para reutilizar `DATABASE_PASSWORD` automaticamente (ou defina uma senha dedicada se o PostgreSQL for externo).

### Execute o backup

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Run it at least once a day, and back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

Cada execução diz ao OneUptime como foi, então Configuração do servidor, no Admin Dashboard, mostra quando o último backup terminou e avisa quando um backup falhou ou o último tem mais de uma semana. Uma execução cujo dump falhou diz isso e termina com um erro, para que um job do cron perceba.

### Copie os backups para fora do servidor

Um backup no mesmo disco que o banco de dados não sobrevive à perda desse disco.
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
- **Grandes volumes de telemetria (`BACKUP DATABASE` nativo)**: defina `CLICKHOUSE_BACKUP_DESTINATION` em `config.env` para um destino de backup do ClickHouse como `S3('https://my-bucket.s3.amazonaws.com/oneuptime/ch-{DAY}', 'ACCESS_KEY', 'SECRET_KEY')` ou `Disk('backups', 'clickhouse-{DAY}')`, e execute `npm run backup -- --clickhouse-native-backup` (ou defina `CLICKHOUSE_NATIVE_BACKUP=true`). O ClickHouse grava diretamente no armazenamento de objetos ou no disco de backup sem transmitir linhas via stdout; os marcadores `{DAY}` e `{TIMESTAMP}` são expandidos automaticamente.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## Execute só o que você precisa

Muitos servidores executam o OneUptime para uma única tarefa, como monitorar sites e publicar uma página de status. Um administrador master pode desativar os produtos que ninguém usa, para todos os projetos do servidor de uma vez, em **Configurações > Produtos** no Admin Dashboard.

- As **predefinições** ajustam todos os botões com um clique: **Monitoramento e páginas de status** mantém Monitores, Incidentes, Plantão, Páginas de status e Manutenção programada; **Resposta a incidentes** acrescenta Alertas, SLOs, Fluxos de trabalho e Runbooks; **Tudo** mantém todos os produtos. **Escolher produtos um a um** liga ou desliga um único produto. Usuários, Equipes e Configurações do projeto estão sempre ativados.
- Um produto desativado some do menu **Produtos** de cada projeto, do Início e da pesquisa, e **Configurações do projeto > Produtos** o mostra como desativado. Um link para uma das páginas dele diz que o produto está desativado neste servidor e quem pode ativá-lo.
- A API, os fluxos de trabalho e os apps do Slack, do Microsoft Teams e do Mattermost se recusam a criar, alterar ou excluir os registros do produto, e o Pergunte à IA o deixa de fora. A leitura continua funcionando, porque os produtos que continuam ativados mostram registros de outros: um incidente cita seus monitores.
- A OneUptime AI não inicia nenhum trabalho no produto: nenhuma investigação, rascunho de post-mortem, correção, correção de código ou insight. Enquanto Runbooks estiver desativado, um runbook continua sendo executado pelo próprio agendamento, webhook e regras, e nada mais inicia um: nem uma pessoa, nem a correção automática, nem a OneUptime AI, nem um playbook de segurança.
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

Seis serviços continuam rodando: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` e `valkey`. O ClickHouse fica, porque os monitores guardam nele seus resultados e logs. No Kubernetes, defina `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` e `globalRunner.enabled: false` nos seus values do Helm.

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

Em um servidor onde o Docker tem menos de 16 GB de memória, `npm start` dá a cada serviço um limite de memória próprio e o grava em `config.env`. Assim, um momento de carga faz um serviço trabalhar dentro do próprio limite, em vez de esgotar a memória do servidor inteiro. Com os buffers compartilhados do PostgreSQL, os limites somam cerca de quatro quintos da memória, e `npm start` mostra o que definiu.

| Configuração | O que limita | Parte da memória | No mínimo |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | O heap do Node.js de `app`, em MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | O ClickHouse, em bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | O Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | O heap do Node.js de `probe-1`, em MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Todo o `probe-1`: seu processo do Node.js e os navegadores das suas execuções sintéticas | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | O heap do Node.js de `ingress`, em MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | O heap do Node.js de `global-runner`, em MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` é de 2048 MB em todo servidor onde é definido: espaço para a sonda e uma execução sintética de até 1,5 GiB, então `probe-1` faz suas execuções sintéticas uma por vez, e o log dele diz isso ao iniciar. Ele não entra nos quatro quintos, porque o navegador de uma execução, em geral de 600 a 900 MiB, ocupa a memória só enquanto a execução dura. Enquanto `config.env` definir `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` ou `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` não dá nenhum limite a `probe-1`, e diz isso a cada inicialização: um `config.env` da versão 18.3.0 ou anterior os define como `4` e `1610612736`, quatro execuções ao mesmo tempo de até 1,5 GiB cada, que não cabem em 2048 MB. Esvazie os dois para que o limite seja definido.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. Com 16 GB ou mais, não define nenhuma, e cada serviço mantém o próprio padrão. Também não define nenhuma com a sobreposição de pouca RAM, que limita cada contêiner por conta própria. Uma instalação anterior a essas configurações tem `VALKEY_MAX_MEMORY=2gb` em `config.env`, que `npm start` mantém: quando ele disser que os limites somam uma parte grande demais da memória, esvazie essa configuração.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

Um serviço Node.js que precisa de mais do que o seu limite para com `JavaScript heap out of memory` nos logs e reinicia. Se continuar reiniciando, `npm run doctor` indica a configuração a aumentar. O ClickHouse recusa uma consulta que o levaria além do limite, e um Valkey cheio recusa gravações, que os remetentes de telemetria tentam de novo. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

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

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### Sobreposição de escala e perfis opcionais (servidores de 16+ GB)

Aplique `docker-compose.scale.yml` para aumentar os limites de memória do PostgreSQL, ClickHouse e Valkey e isolar opcionalmente camadas dedicadas de `worker`, `telemetry-writer` e `pgbouncer` usando perfis do Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Perfil | O que adiciona | Configurações correspondentes em `config.env` |
| --- | --- | --- |
| `worker` | Workers dedicados de fila BullMQ (`WORKER_REPLICAS`, padrão `2`). | Defina `DISABLE_QUEUE_WORKERS=true` para que `app` atenda apenas API/UI/ingestão. |
| `telemetry-writer` | Camada de gravação fan-in de tamanho fixo para o ClickHouse (`TELEMETRY_WRITER_REPLICAS`, padrão `2`). | Defina `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Agrupador transacional de conexões PgBouncer na porta interna `6432`. | Defina `DATABASE_HOST=pgbouncer` e `DATABASE_PORT=6432`. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Os contêineres `worker` iniciam apenas os workers de fila (`APP_ROLE=worker`), e os contêineres `telemetry-writer` apenas os endpoints de telemetria (`APP_ROLE=telemetry-writer`): nenhum deles atende a API, a interface ou a documentação, nem escuta OTLP via gRPC ou MQTT. Para que um deles inicie também a API, a interface e a documentação, defina `WORKER_APP_ROLE=all` ou `TELEMETRY_WRITER_APP_ROLE=all` no `config.env`.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

Você também pode ajustar os limites dos bancos diretamente em `config.env` por meio de `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` e `SCALE_VALKEY_MAX_MEMORY`.

## Atualizar o OneUptime

Faça backup primeiro e depois execute:

```bash
git checkout release
npm run update
```

O `npm run update` adiciona ao seu `config.env` as configurações novas do `config.example.env` (seus próprios valores ficam), baixa as imagens novas e reinicia o OneUptime. Como o `npm start`, ele termina com **OneUptime is up!**

Passar para uma nova versão principal (da 13 para a 14, por exemplo) pode exigir mais: leia [Atualizar o OneUptime para uma nova versão](/docs/installation/upgrading) antes de começar.

`APP_TAG=release` no `config.env` sempre baixa a versão mais recente da Community Edition. Para ficar em uma versão, defina `APP_TAG` com o número dela, por exemplo `14.0.22`. Para a Enterprise Edition, as tags são `enterprise-release` e `enterprise-14.0.22`.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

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

## Verificar a sua instalação

Quando algo não funcionar, execute o doctor na pasta `oneuptime`:

```bash
npm run doctor
```

Ele lista o que está errado, o mais grave primeiro, cada linha com a correção exata, e termina com **Everything looks right.** ou com o número de coisas a corrigir. Ele verifica cada contêiner e mostra as últimas linhas do log dos que não estão rodando, o `config.env`, se o `HOST` chega a este servidor e se um proxy à frente dele repassa o nome do host e o `X-Forwarded-Proto`, o certificado quando `PROVISION_SSL` está ativado e o espaço livre em disco. Também pergunta ao OneUptime o que ele vê de si mesmo: PostgreSQL, ClickHouse e Valkey, as migrações, as filas, a versão e as etapas de configuração do servidor, como e-mail e sondas. Linhas marcadas com • são úteis de saber, mas não são falhas, e não entram na contagem: quais produtos estão desativados neste servidor e onde isso foi definido. Um nome em `SERVER_PRODUCTS` que o OneUptime não conhece é marcado com ! para você conferir. O `npm start` termina com as mesmas verificações e diz apenas o que precisa de atenção. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

Para ver também os erros recentes de cada serviço, cada um com o nome do serviço:

```bash
npm run doctor -- --logs
```

Ele termina com o código `1` quando algo marcado com ✗ precisa de correção, para que um script possa executá-lo. O Admin Dashboard mostra o que o OneUptime vê de si mesmo no topo de **Integridade do OneUptime**, e no Kubernetes o `HelmChart/Public/diagnose.sh` o imprime e depois verifica o endereço que as pessoas abrem e o certificado dele.

## Solução de problemas

Comece com `npm run doctor`: ele aponta a maioria dos problemas abaixo, com a correção.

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
A verificação que encerra o `npm start` desistiu antes de o OneUptime responder. A primeira inicialização pode demorar mais do que a verificação espera, enquanto as imagens são baixadas e os bancos de dados são criados. Veja o que está em execução e leia os logs:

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

Quando um pedido falha, o app registra um erro que começa com `CoreSSL:EnsurePrimaryHostCertificate`, seguido do motivo:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details A sonda incluída aparece como Desconectado depois que você mudou a porta do ingress
O Admin Dashboard lista a sonda em **Configurações > Compartilhado com todos os projetos > Sondas globais**. Ela alcança o OneUptime em `GLOBAL_PROBE_1_ONEUPTIME_URL`, que por padrão é `http://localhost` (porta 80). O `npm start` muda essa URL para a porta do ingress enquanto ela aponta para `localhost`. Se você a definiu com outro endereço, ou iniciou o OneUptime com a Docker CLI, defina-a com a nova porta do ingress, por exemplo `http://localhost:8080`, e reinicie o OneUptime.
:::

## Próximos passos

:::cards
- [Terminar de configurar o servidor](/docs/installation/self-hosting-guide#terminar-de-configurar-o-servidor): O e-mail, depois SMS e chamadas, cada um com um teste.
- [Início rápido](/docs/introduction/quickstart): Seu primeiro monitor, sua primeira política de plantão e sua primeira página de status.
- [Atualizar o OneUptime para uma nova versão](/docs/installation/upgrading): O que cada versão principal exige de você.
- [Arquitetura auto-hospedada](/docs/self-hosted/architecture): Como os componentes se encaixam.
:::
