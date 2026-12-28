# CrowdSec

Receba os alertas do [CrowdSec](https://www.crowdsec.net/) nos eventos de segurança do OneUptime à medida que o CrowdSec os gera, bloqueie com o CrowdSec os endereços da lista de bloqueio do seu projeto, e compare os seus eventos com os endereços que o CrowdSec bane. O próprio plugin de notificação do CrowdSec envia cada alerta para uma conexão do CrowdSec, que abre casos a partir das detecções do CrowdSec. Depois que você ativa o bloqueio, o OneUptime bane cada endereço e cada rede que você bloqueia pela Local API do CrowdSec, desafia com um captcha onde os seus bouncers conseguem mostrar um, e cada bouncer que lê a Local API aplica isso. Quando o próprio CrowdSec bane um dos seus próprios endereços, o OneUptime avisa na hora. Um feed de inteligência de ameaças lê as decisões do CrowdSec como um bouncer faz, então um login ou uma sessão de VPN de um endereço que o CrowdSec baniu em outro lugar também corresponde.

:::cards
- [Configurar a conexão](#configurar-a-conexão): Uma conexão, e a notificação que envia para ela os alertas do CrowdSec.
- [O que é recebido](#o-que-é-recebido): Como cada alerta do CrowdSec vira um evento de segurança.
- [Bloquear endereços com o CrowdSec](#bloquear-endereços-com-o-crowdsec): Bana no CrowdSec os endereços e as redes da sua lista de bloqueio, ou desafie-os com um captcha.
- [A sua própria CA e as máquinas com um certificado](#uma-local-api-atrás-da-sua-própria-ca): Alcance uma Local API assinada pela sua própria CA, e faça login com um certificado TLS.
- [Quando o CrowdSec bane o seu próprio endereço](#quando-o-crowdsec-bane-um-dos-seus-próprios-endereços): O caso que ele abre, e a correção.
- [Ler as decisões do CrowdSec](#ler-as-decisões-do-crowdsec): Os endereços que o CrowdSec bane, incluindo a lista de bloqueio da comunidade, como um feed de inteligência de ameaças.
- [Ler as listas de bloqueio do CrowdSec](#ler-as-listas-de-bloqueio-do-crowdsec): As listas que o CrowdSec Console serve, como um feed de inteligência de ameaças.
- [Solução de problemas](#solução-de-problemas): O que cada erro significa e o que mudar.
:::

## Como funciona

```mermaid title="De um alerta do CrowdSec a um evento de segurança"
flowchart TB
    crowdsec["O CrowdSec gera<br/>um alerta"] --> profile["Um perfil o envia<br/>para a notificação<br/>oneuptime"]
    profile --> post["O plugin http<br/>o publica na<br/>conexão"]
    post --> event["Ele é salvo como<br/>Detection Finding"]
```

A Local API do CrowdSec entrega cada alerta que um perfil envia para uma notificação ao plugin dessa notificação. A notificação da conexão usa o plugin `http` do CrowdSec: ele publica o alerta, no JSON do próprio CrowdSec, na ingestão de eventos de segurança com a sua chave de ingestão, nomeando a conexão. O OneUptime o salva como um evento [OCSF](https://schema.ocsf.io/) Detection Finding (classe `2004`), o confronta com as suas regras de detecção e abre um caso a partir de cada uma das detecções do próprio CrowdSec que atinge o nível de **Abrir casos a partir de** da conexão. Nada é consultado: um alerta chega segundos depois de o CrowdSec gerá-lo.

## Antes de começar

- No OneUptime, a função Proprietário do projeto, Administrador do projeto ou Administrador de segurança. As funções Membro de segurança e Visualizador de segurança veem as conexões, mas não podem alterá-las.
- CrowdSec 1.5 ou posterior, com a Local API dele e o plugin de notificação `http` que vem com ele. Esta página foi escrita com base no CrowdSec v1.8.2.
- HTTPS de saída do host que executa a Local API do CrowdSec para o seu OneUptime.
- Para também bloquear endereços: uma Local API que o OneUptime consiga alcançar, e uma máquina para o OneUptime, com uma senha ou um certificado do cliente TLS (veja [Bloquear endereços com o CrowdSec](#bloquear-endereços-com-o-crowdsec)).
- Para ler as decisões do CrowdSec: uma Local API que o OneUptime consiga alcançar, e um bouncer para o OneUptime (veja [Ler as decisões do CrowdSec](#ler-as-decisões-do-crowdsec)).

## Configurar a conexão

:::steps
### Adicionar a conexão no OneUptime

Abra **Produtos → Eventos de segurança → Conexões** (`/dashboard/{projectId}/security-events/connections`), clique em **Adicionar conexão**, escolha **CrowdSec** e clique em **Próximo**. Para receber só os alertas, deixe vazias todas as configurações da tabela abaixo; para também bloquear endereços, preencha-as.

### Testar antes de salvar

Clique em **Testar estas configurações** em **Testar antes de salvar**. Sem uma Local API definida, o teste diz isso e não contata nada; com uma, ele alcança a Local API e entra como a máquina, e não salva nada. Depois clique em **Próximo**, dê à conexão um **Nome** na etapa **Alertas**, escolha o valor de **Abrir casos a partir de** e crie-a.

### Salvar a notificação no host do CrowdSec

Criar a conexão abre o **Enviar alertas** dela, que você abre de novo pela linha da conexão. Em **Escolha uma chave de ingestão**, escolha uma chave e depois salve a notificação que ele mostra, com a sua chave e a sua conexão já preenchidas, no host que executa a Local API do CrowdSec:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Enviar os alertas dos seus perfis para esta notificação

Em `/etc/crowdsec/profiles.yaml`, adicione `oneuptime` às `notifications` de cada perfil cujos alertas o OneUptime deve receber e depois recarregue o CrowdSec:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Enviar um alerta de teste

```bash
sudo cscli notifications test oneuptime
```

**Enviar alertas** diz quando ele chega, e **Ver alertas** o abre nos eventos de segurança. É um evento de gravidade Informational, e não abre nenhum caso.
:::

| Configuração | O que informar |
| --- | --- |
| **URL da Local API** | Somente para bloquear endereços: onde o OneUptime acessa a Local API do CrowdSec, como `https://crowdsec.example.com:8080`. Use `https` sempre que a conexão atravessar uma rede. |
| **ID da máquina** | Somente para bloquear endereços: a máquina com que o OneUptime faz login com uma senha, adicionada no host do CrowdSec com `sudo cscli machines add oneuptime --auto -f -`. Uma máquina que faz login com um certificado não precisa de um. |
| **Bloquear endereços com o CrowdSec** | Desativada em uma conexão nova. Ativada, bane no CrowdSec os endereços, intervalos e redes da sua lista de bloqueio, e precisa da URL da Local API e de uma máquina (veja [Bloquear endereços com o CrowdSec](#bloquear-endereços-com-o-crowdsec)). |
| **Desafio com captcha** | Desativado em uma conexão nova. Ativado, um desafio é uma decisão de captcha no CrowdSec. Ative-o só quando os seus bouncers conseguirem mostrar um captcha: um bouncer de firewall não consegue, e deixa o endereço passar (veja [Desafio com captcha](#desafio-com-captcha)). |
| **Senha da máquina** | Somente para bloquear endereços: a senha que o `cscli` mostrou para a máquina. Deixe-a vazia para uma máquina que faz login com um certificado. Ela é criptografada, nunca devolvida pela API e nunca mais mostrada. Substitua-a com **Atualizar credenciais** na conexão. |
| **Certificado da CA** | Em **Mais campos**, opcional: o certificado da sua própria CA, em PEM, quando ela assinou o certificado da Local API. O OneUptime então verifica o certificado da Local API com ele (veja [Uma Local API atrás da sua própria CA](#uma-local-api-atrás-da-sua-própria-ca)). |
| **Certificado do cliente** | Em **Mais campos**, opcional: para uma máquina que faz login com um certificado TLS em vez de uma senha, o certificado dela em PEM. |
| **Chave do cliente** | Em **Mais campos**, com o certificado do cliente: a chave privada dele em PEM, sem frase secreta. Criptografada como a senha. |

A etapa **Alertas** também tem uma **Descrição** opcional, e **Habilitado**, que começa ativado. Uma conexão que não está habilitada guarda como eventos os alertas que recebe, e não abre nenhum caso a partir deles.

Em um contêiner, a notificação vai na pasta montada em `/etc/crowdsec/notifications/`, e um reinício do contêiner a lê. Uma instalação no Kubernetes a declara nos valores do Helm em `config.notifications`, com `profiles.yaml` ao lado em `config`.

## O que é recebido

Cada alerta que o CrowdSec envia vira um evento Detection Finding (classe OCSF `2004`), com fornecedor e produto `CrowdSec`:

| Campo do CrowdSec | Coluna do OneUptime |
| --- | --- |
| `uuid`, ou um hash de um alerta sem ele | UID do evento, que também serve para descartar duplicatas |
| `stop_at`, ou `start_at` | Horário do evento |
| `scenario` | ID da regra, e o nome da regra: o título do cenário no CrowdSec Hub, ou o nome dele |
| `source.ip`, ou `source.value` de um alerta `Ip` | IP principal |
| `target_fqdn` ou `target_host` do alerta ou dos eventos dele, senão a `machine` que os eventos dele nomeiam | Host de destino |
| `target_user`, `target_uri` | Usuário e recurso de destino |
| O `type` da primeira decisão | Status: `Blocked` para um banimento, `Challenge` para um captcha, `Logged` sem decisão ou no modo de simulação |
| O comportamento do cenário | Gravidade, e as táticas e técnicas MITRE ATT&CK dele |
| Todo o resto, como `source.cn`, `source.as_name` e `events_count` | `attributes`: os campos do alerta achatados em chaves com pontos, os 10 primeiros eventos dele inteiros, e a leitura do OneUptime em `crowdsec.` |

Um alerta do CrowdSec não tem gravidade própria, então o OneUptime a tira do que o cenário detecta, como o CrowdSec Hub o rotula (`ssh:bruteforce`, `http:exploit`):

| Comportamento | Gravidade |
| --- | --- |
| Um exploit, como uma CVE ou o que o componente AppSec bloqueou, ou o que um atacante faz depois de entrar | High |
| Força bruta, negação de serviço, fraude, um login impossível, ou um comportamento que o OneUptime não sabe classificar | Medium |
| Varreduras, sondagens, rastreamentos, bots, spam e mudanças de auditoria na nuvem | Low |
| Os cenários de teste do próprio CrowdSec | Informational |

Com **Abrir casos a partir de** em **Alta e acima**, os exploits do CrowdSec abrem casos, e os banimentos do dia a dia de scanners e de quem tenta adivinhar senhas continuam como eventos para as suas regras de detecção. Só as detecções do próprio CrowdSec abrem casos. Uma decisão que alguém adicionou com `cscli` ou no Console do CrowdSec, um endereço de uma lista de bloqueio do CrowdSec, o alerta de teste e os próprios banimentos do OneUptime que voltam são Informational, e não abrem nenhum. Um alerta enviado duas vezes, como faz o `cscli notifications reinject`, é salvo uma vez só.

## Bloquear endereços com o CrowdSec

Ative **Bloquear endereços com o CrowdSec** em uma conexão, e os endereços, intervalos e redes da [lista de bloqueio](/docs/telemetry/security-cases#lista-de-bloqueio) do seu projeto são banidos no CrowdSec. Cada bouncer que lê a Local API dele, como os bouncers de firewall, nginx e Traefik, bloqueia um endereço ou um intervalo onde roda, como bloqueia os banimentos do próprio CrowdSec. Os bloqueios passam pelas mesmas aprovações, os mesmos limites da resposta automática e o mesmo **Revogar** que qualquer outro lugar onde a sua lista de bloqueio é aplicada.

A chave fica desativada em uma conexão nova. Para ativá-la:

1. No host do CrowdSec, adicione uma máquina para o OneUptime; o comando mostra a senha dela:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Deixe o OneUptime alcançar a Local API, que escuta em `127.0.0.1:8080` salvo indicação em contrário: defina `api.server.listen_uri` no `config.yaml` do CrowdSec, sirva-a por TLS ou atrás de um proxy `https`, e libere os endereços do OneUptime no seu firewall.
3. Edite a conexão, preencha **URL da Local API** e **ID da máquina**, coloque a senha em **Senha da máquina**, ative **Bloquear endereços com o CrowdSec** e salve. Uma máquina que faz login com um certificado TLS informa em vez disso o seu **Certificado do cliente** e a sua **Chave do cliente** (veja [Fazer login com um certificado TLS](#fazer-login-com-um-certificado-tls)). **Testar conexão** então verifica se a máquina faz login e lê os banimentos do OneUptime, sem alterar nada.

Como um banimento é criado, e como ele termina:

- Cada bloqueio é uma decisão de banimento, criada como o `cscli decisions add` cria uma, sob o cenário `oneuptime/blocklist`. O CrowdSec a guarda como uma decisão manual, então ela nunca é compartilhada com a Central API do CrowdSec, a menos que você compartilhe decisões manuais. O OneUptime só lê e remove os próprios banimentos, nunca um que uma pessoa ou o CrowdSec criou.
- Um bloqueio com fim é um banimento até exatamente esse fim, e o CrowdSec o revoga sozinho nesse momento, consiga o OneUptime alcançá-lo ou não. Um bloqueio até ser revogado é um banimento de 7 dias, renovado quando restam 3 dias ou menos, então um banimento que o OneUptime não mantém mais termina em até uma semana.
- **Revogar** remove o banimento em até um minuto. Um banimento removido no CrowdSec, pelo `cscli decisions delete` ou por um flush, é criado de novo em poucos minutos enquanto o bloqueio durar.
- Um endereço ou um intervalo em uma das listas de permissão do CrowdSec nunca é banido: o bloqueio o mostra como não aplicado ali, nomeando a lista de permissão, e um banimento já criado é removido assim que uma lista de permissão contém o endereço.
- Os endereços do seu próprio projeto, como os seus **Proxies confiáveis**, balanceadores de carga e redes de borda, nunca são bloqueados em lugar nenhum, inclusive no CrowdSec. Quando o próprio CrowdSec bane um deles, o OneUptime avisa (veja [Quando o CrowdSec bane um dos seus próprios endereços](#quando-o-crowdsec-bane-um-dos-seus-próprios-endereços)).
- Um domínio, uma URL ou um arquivo não é enviado ao CrowdSec.

Quando a Local API não pode ser alcançada, nada muda no CrowdSec: os banimentos que ele mantém ficam, e terminam quando terminam. **Aplicado por** na **Lista de bloqueio** diz quando o CrowdSec manteve cada bloqueio pela última vez, e como o mantém, e o OneUptime tenta de novo depois de 1 minuto e depois espera o dobro a cada vez, até 30 minutos. Um bloqueio novo espera até poder ser criado.

### Desafio com captcha

Um desafio - **Desafiar esta rede** em Campanhas, **Desafio em vez disso** em um caso, uma política de resposta automática que desafia - é uma decisão `captcha` no CrowdSec assim que você ativa **Desafio com captcha** na conexão. Ela é criada, lida de volta, renovada e revogada como um banimento. Só alguns bouncers mostram um captcha:

| Bouncer | O que ele faz com uma decisão `captcha` |
| --- | --- |
| nginx, OpenResty | Mostra um captcha assim que tem as chaves de um provedor de captcha (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Até lá, faz o que o seu `FALLBACK_REMEDIATION` diz: banir, a menos que você o tenha mudado. |
| Traefik | Mostra um captcha assim que o seu provedor de captcha está definido (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), e bane o endereço até lá. |
| Cloudflare Worker | Mostra o Cloudflare Turnstile, em cada zona cujas `actions` incluem `captcha`. |
| Firewall | Nada: só aplica banimentos (`supported_decisions_types: [ban]`), e deixa o endereço passar. |

Com a chave desativada, um desafio não é aplicado no CrowdSec, e o **Aplicado por** dele diz como mudar isso. O desafio de uma política de resposta automática, que recorre a um bloqueio onde um desafio não pode ser mantido, é ali um banimento em vez disso.

### Redes pelo AS

Uma rede inteira pelo seu AS, como **Desafiar esta rede** em Campanhas a desafia, é uma decisão de escopo `AS` no CrowdSec, cujo valor é só o número (`64500` para `AS64500`): um captcha assim que **Desafio com captcha** está ativado, e um banimento para um bloqueio da rede. Ela é lida de volta, renovada e revogada como a decisão de um endereço. Só um bouncer que pede à Local API as decisões de AS a aplica, como o bouncer do Cloudflare Worker, que compara o AS de cada requisição. Os bouncers de firewall, nginx, OpenResty e Traefik só leem endereços e intervalos, e o **Aplicado por** do bloqueio diz isso.

## Uma Local API atrás da sua própria CA

Quando a Local API serve um certificado assinado pela sua própria CA (`api.server.tls.cert_file` no `config.yaml` do CrowdSec), cole o certificado dessa CA em **Certificado da CA**, em **Mais campos** na etapa **Credenciais**, com uma **URL da Local API** que comece com `https`. O OneUptime então verifica o certificado da Local API só com essa CA, ainda verificando o nome e as datas dele, e nunca pula a verificação. Sem ele, o certificado da Local API é verificado com as CAs em que o OneUptime confia para cada requisição.

### Fazer login com um certificado TLS

Uma máquina pode fazer login com um certificado do cliente TLS em vez de uma senha, o mTLS do CrowdSec. Nenhum comando `cscli` a adiciona: a Local API cria a máquina na primeira vez que ela faz login, já validada, como `<the certificate's CN>@<OneUptime's address>`, quando:

- `api.server.tls.ca_cert_path` no `config.yaml` nomeia a CA que assinou o certificado;
- a OU do certificado é uma das que `api.server.tls.agents_allowed_ou` lista: `agent-ou`, a menos que você a tenha mudado.

Por exemplo, com o certificado e a chave da sua CA:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Cole `oneuptime.crt` em **Certificado do cliente** e `oneuptime.key` em **Chave do cliente**, deixe **ID da máquina** e **Senha da máquina** vazios, e salve. O OneUptime guarda os dois como guarda uma senha: criptografados, nunca devolvidos pela API. Uma chave protegida por uma frase secreta é recusada: salve-a sem a frase, com `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Testar conexão** nomeia a máquina com que a Local API o conectou.

## Quando o CrowdSec bane um dos seus próprios endereços

O OneUptime nunca bloqueia um endereço que o seu projeto considera como seu - os seus **Proxies confiáveis**, balanceadores de carga, redes de borda, sondas e os endereços que os registros dele nomeiam -, nem no CrowdSec nem em lugar nenhum. Mas o CrowdSec toma as próprias decisões: um cenário que dispara com o tráfego que o seu próprio proxy encaminha pode banir o endereço do proxy, e cada bouncer então corta todos que estão atrás dele.

Quando um alerta que o CrowdSec envia contém uma decisão sobre um desses endereços - dele, de uma pessoa ou de uma lista -, o OneUptime avisa na hora:

- o evento de segurança do alerta começa por isso, como em `CrowdSec banned your own address 203.0.113.10.`, e diz o que é o endereço; os atributos `oneuptime.crowdsec.own_address` dele o nomeiam;
- um caso próprio é aberto, High, seja qual for o **Abrir casos a partir de** da conexão, e um banimento posterior do endereço entra nele enquanto estiver aberto. Uma conexão que não está habilitada não abre nenhum;
- os seus Administradores de segurança, ou os seus Proprietários do projeto quando não há nenhum, recebem por e-mail um link para o caso.

Um endereço privado só conta onde um dos seus registros o nomeia, como um intervalo de proxies confiáveis: o próprio `crowdsecurity/whitelists` do CrowdSec deixa os intervalos privados de fora por padrão. O que protege um endereço só é nomeado onde todos que leem o caso podem vê-lo, então o nome de um host ou de um recurso de nuvem fica de fora.

O **Plano de resposta** do caso tem a correção:

1. **Revogar o banimento do CrowdSec** encerra, pela conexão, cada decisão em vigor sobre o endereço, seja quem for que a criou: um clique enquanto **Bloquear endereços com o CrowdSec** está ativada, para Proprietários do projeto, Administradores do projeto e Administradores de segurança. Caso contrário, a etapa dá o comando a executar no host do CrowdSec:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Adicione o endereço a uma lista de permissão no host do CrowdSec (CrowdSec 1.6.8 ou posterior), para que ele nunca mais seja banido. Adicioná-lo também revoga na hora as decisões do CrowdSec sobre ele:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Se o endereço é de um proxy, o CrowdSec o baniu porque leu as requisições do proxy como sendo do próprio proxy: faça o servidor web atrás do proxy registrar o endereço do cliente de cada requisição (o `X-Forwarded-For` dela), para que o CrowdSec julgue o cliente.

## Ler as decisões do CrowdSec

Um [feed de inteligência de ameaças](/docs/telemetry/threat-intelligence) da origem **Decisões do CrowdSec** lê as decisões que a sua Local API mantém, como um dos bouncers dela as lê, e compara o resto dos seus eventos com elas: um login, uma sessão de VPN ou um fluxo de um endereço que o CrowdSec bane corresponde, mesmo que o CrowdSec nunca o tenha visto. Ele lê cada decisão, seja quem for que a tomou: as próprias detecções do CrowdSec, a lista de bloqueio da comunidade que só um Security Engine recebe, o Console e as listas de bloqueio que ele assina, e uma pessoa com `cscli decisions add`.

:::steps
### Adicionar um bouncer para o OneUptime

No host do CrowdSec, adicione um bouncer exclusivo do OneUptime; o comando mostra a chave de API dele:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

A chave de um bouncer só lê decisões. Nunca reutilize a chave de outro bouncer: a Local API guarda em que ponto das decisões cada bouncer está, e dois leitores de uma mesma chave perderiam, cada um, o que foi enviado ao outro.

### Deixar o OneUptime alcançar a Local API

A Local API escuta em `127.0.0.1:8080` salvo indicação em contrário: defina `api.server.listen_uri` no `config.yaml` do CrowdSec, sirva-a por TLS ou atrás de um proxy `https`, e libere os endereços do OneUptime no seu firewall. Um feed verifica o certificado da Local API com as CAs em que o OneUptime confia para cada requisição, e não aceita um certificado de CA próprio: uma Local API assinada pela sua própria CA é lida por uma conexão (veja [Uma Local API atrás da sua própria CA](#uma-local-api-atrás-da-sua-própria-ca)), não por um feed.

### Criar o feed

Abra **Produtos → Eventos de segurança → Detecções → Inteligência de ameaças**, clique em **Criar: Feed de inteligência de ameaças**, escolha **Decisões do CrowdSec** e preencha a **URL da Local API** dele, como o `api_url` de um bouncer, e a **Chave de API do bouncer**. Um feed novo do CrowdSec é lido a cada 5 minutos.
:::

Como o feed lê as decisões:

- Pelo fluxo de decisões, `GET /v1/decisions/stream`, como um bouncer: todas as decisões em vigor na primeira consulta e uma vez por dia (`startup=true`), e entre elas o que mudou desde a última consulta. Ele pede todas as decisões (`dedup=false`), de endereços e intervalos, e nenhuma das do próprio OneUptime (`scenarios_not_containing=oneuptime/`).
- Cada decisão é um indicador, com o cenário dela como nome, enquanto a decisão durar: ele deixa de corresponder quando a decisão termina, consultado ou não. Uma decisão excluída com `cscli decisions delete` deixa de corresponder na próxima consulta.
- Uma decisão sobre um intervalo, como as que as listas de bloqueio do Console criam, corresponde a cada endereço dentro dele. Uma decisão em simulação, que o CrowdSec não aplica em lugar nenhum, não é lida.
- Os próprios banimentos do OneUptime, criados sob o cenário `oneuptime/blocklist` quando [Bloquear endereços com o CrowdSec](#bloquear-endereços-com-o-crowdsec) está ativado, nunca são lidos de volta como indicadores, então um bloqueio nunca volta como inteligência que o bloqueia de novo.
- Quando uma consulta falha, a Local API pode já ter avançado o bouncer, então a próxima consulta lê todas as decisões de novo. O mesmo vale para a primeira consulta depois de uma nova **URL da Local API** ou de uma nova **Chave de API do bouncer**.

As decisões são do CrowdSec: você pode usar o que o seu Security Engine recebe nas suas próprias ferramentas, mas nunca repassar. Os indicadores de um feed só são comparados com os eventos do próprio projeto dele, e nunca são compartilhados com outro projeto.

## Ler as listas de bloqueio do CrowdSec

O CrowdSec Console serve as listas de bloqueio que a sua organização assina como uma integração Raw IP List: um endereço por linha, protegido por usuário e senha. Um [feed de inteligência de ameaças](/docs/telemetry/threat-intelligence) as lê e compara os seus eventos com elas:

1. No CrowdSec Console, crie uma integração Raw IP List. A agregação de IP pode ficar ativada: um intervalo que ela cria, como `198.51.100.0/24`, corresponde a cada endereço dentro dele. Copie o endpoint, o usuário e a senha dela.
2. No OneUptime, abra **Produtos → Eventos de segurança → Detecções → Inteligência de ameaças**, clique em **Criar: Feed de inteligência de ameaças** e escolha **Lista de indicadores**.
3. Cole o endpoint como **URL da lista**, escolha **Usuário e senha** em **Login** e cole os dois. No plano Community do CrowdSec, que permite um download por dia, defina **Intervalo de consulta (minutos)** como `1440`.

As listas são do CrowdSec: você pode usá-las nas suas próprias ferramentas, mas não redistribuí-las. O OneUptime não oferece nenhuma lista própria.

## Testar conexão

**Testar conexão** na linha de uma conexão, e **Testar estas configurações** no formulário, rodam no processo da API, não em um worker em segundo plano. Eles fazem estas verificações, em ordem:

| Verificação | O que ela verifica |
| --- | --- |
| **Configuração** | As configurações estão todas vazias, ou nomeiam uma Local API e uma máquina - o ID e a senha dela, ou o certificado do cliente e a chave dela - e estão bem formadas: cada certificado em PEM, a chave do cliente a do próprio certificado, e usadas por `https`. Nada é contatado quando isso falha. |
| **Reach CrowdSec's Local API** | `GET /health` responde, e por `https` o certificado dela é válido: assinado pelo seu **Certificado da CA** quando você informou um. Sem uma Local API definida, a verificação diz que a conexão só recebe alertas, e as três seguintes não rodam. |
| **Sign in to the Local API** | `POST /v1/watchers/login` aceita a máquina e a senha dela, ou o certificado do cliente dela, e nomeia a máquina com que fez login. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` responde, e quantos endereços e intervalos elas contêm. Uma Local API anterior à 1.6.8, que não tem nenhuma, passa. |
| **Block with CrowdSec** | Só com **Bloquear endereços com o CrowdSec** ativada: a máquina consegue ler de volta as decisões do OneUptime, e quantas estão em vigor. A verificação não altera nada. |
| **Background workers**, **Security event storage** | O lado do próprio OneUptime: um processo pega os jobs da fila Worker, que colocam seus bloqueios no CrowdSec, e o armazenamento de eventos de segurança, onde os alertas do CrowdSec são salvos, responde. |
| **Alerts received** | Para uma conexão salva: quando chegou o último alerta. Nenhum ainda é um aviso, que explica como enviar um alerta de teste. |

Um teste nunca bane nem remove nada. **Copiar relatório** copia a lista de verificações como JSON, sem a senha nem tokens.

## Solução de problemas

A **Integridade** da conexão mostra **Aguardando alertas** até o primeiro alerta chegar, depois **Recebendo alertas**, por mais que o próximo demore; **Casos pausados** significa que a conexão não está habilitada. O CrowdSec escreve o que o plugin respondeu no próprio log, `/var/log/crowdsec.log`, como `HTTP server returned non 200 status code`.

:::details Nenhum alerta chega
- Rode `sudo cscli notifications list`: `oneuptime` precisa estar listada, e ativa em um perfil. Uma notificação que nenhum perfil nomeia não envia nada.
- `401`: a chave de ingestão em `x-oneuptime-token` está ausente, errada ou expirada, e `422`: ela está desativada. Escolha uma chave em **Enviar alertas** e copie a notificação de novo.
- `400`: o endereço não nomeia nenhuma conexão do CrowdSec deste projeto. Copie o endereço do **Enviar alertas** da conexão: ele termina no ID da conexão.
- Nada no log: o host do CrowdSec não consegue alcançar o seu OneUptime. Verifique o HTTPS de saída dele, e o proxy dele.
:::

:::details Testar conexão falha em Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` significa que nada respondeu: a Local API escuta em `127.0.0.1` por padrão, então o OneUptime não consegue alcançá-la até que `api.server.listen_uri` e o seu firewall permitam. Um aviso de que ela responde por `http` significa que a senha da máquina atravessa a rede sem criptografia: sirva a Local API por TLS, ou coloque um proxy `https` na frente dela.
:::

:::details Testar conexão falha em Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` termina com o que fazer: verifique o ID da máquina e a senha com `sudo cscli machines list`, valide uma máquina ainda não validada com `sudo cscli machines validate oneuptime`, ou adicione uma máquina que faça login com senha. Salve uma senha nova com **Atualizar credenciais**.

Com um certificado do cliente, a falha diz o que a Local API esperava: uma OU que `api.server.tls.agents_allowed_ou` lista, um certificado assinado pela CA em `api.server.tls.ca_cert_path`, ou nenhuma máquina que faça login com uma senha com o mesmo nome. Crie o certificado de novo como em [Fazer login com um certificado TLS](#fazer-login-com-um-certificado-tls), ou altere o `config.yaml` da Local API.
:::

:::details Um certificado é recusado
`The Local API's certificate is signed by a CA OneUptime does not trust`: cole em **Certificado da CA** o certificado da CA que assinou `api.server.tls.cert_file`. Quando a conexão já tem um, ele não é o dessa CA: cole o certo. Um certificado que expirou, ainda não é válido ou não é para o nome na **URL da Local API** é informado como tal: renove-o, verifique os dois relógios, ou alcance a Local API por um nome que o certificado dela lista. O OneUptime nunca pula a verificação.

`The Local API refused the client certificate`: assine-o com a CA em `api.server.tls.ca_cert_path`, ou crie um novo quando ele tiver expirado ou for revogado. Uma chave protegida por uma frase secreta, ou que não é a do certificado, é recusada antes de qualquer contato.
:::

:::details Um bloqueio não é aplicado no CrowdSec
Passe o mouse sobre o **Aplicado por** dele: ele nomeia uma lista de permissão que contém o endereço, um desafio que o CrowdSec não aplica enquanto **Desafio com captcha** está desativado, ou o erro da Local API. Um bloqueio que o CrowdSec mantém diz como ele o mantém, e quais bouncers não o aplicam: um captcha não é mostrado pelo bouncer de firewall, e uma rede pelo seu AS só é aplicada por um bouncer que lê decisões de AS. Enquanto a Local API não pode ser alcançada, o OneUptime continua tentando, e os banimentos que o CrowdSec já mantém continuam em vigor.
:::

:::details O Último erro de um feed de Decisões do CrowdSec diz que a Local API recusou a chave de API do bouncer
`HTTP 403: {"message":"access forbidden"}`: a Local API não conhece nenhum bouncer com essa chave. Verifique-a com `sudo cscli bouncers list`, adicione um com `sudo cscli bouncers add oneuptime-threat-intel` e salve a chave dele com **Atualizar credenciais** no feed. `could not be reached` significa que o OneUptime não consegue alcançar a **URL da Local API**: veja [Ler as decisões do CrowdSec](#ler-as-decisões-do-crowdsec).
:::

:::details O CrowdSec envia os alertas, mas nenhum é salvo
O OneUptime salva o que o CrowdSec envia dentro da própria requisição que o traz, com ou sem workers em segundo plano: nada é salvo depois. Quando não consegue salvar um alerta, ele responde `503` com `Retry-After`, e **Testar conexão** mostra uma verificação **Security event storage** que falhou. Em uma instalação auto-hospedada, verifique se o ClickHouse está rodando e se o aplicativo consegue alcançá-lo.
:::

## Próximos passos

:::cards
- [Eventos de segurança](/docs/telemetry/security-events): Pesquise, correlacione e alerte sobre o que o CrowdSec envia.
- [Casos de segurança](/docs/telemetry/security-cases): Trabalhe nos casos que as detecções do CrowdSec abrem, e bloqueie a partir deles.
- [Inteligência de ameaças](/docs/telemetry/threat-intelligence): Compare os seus eventos com as decisões e as listas de bloqueio do CrowdSec.
- [Visão geral das integrações](/docs/integrations/index): As outras ferramentas que você pode conectar.
:::
