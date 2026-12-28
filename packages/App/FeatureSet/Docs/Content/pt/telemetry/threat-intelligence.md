# Inteligência de ameaças (STIX/TAXII)

Um feed de inteligência de ameaças traz para o OneUptime endereços IP e intervalos de endereços, domínios, URLs, endereços de e-mail e hashes de arquivos maliciosos conhecidos, e avisa você quando os seus [eventos de segurança](/docs/telemetry/security-events) mencionam um deles. Um feed lê uma origem: uma lista de indicadores em um endereço https, como as listas gratuitas que o OneUptime adiciona com um clique, uma coleção TAXII 2.1 de indicadores STIX 2.1 do seu próprio servidor MISP, OpenCTI ou OpenTAXII ou de um fornecedor, os indicadores que o Google SecOps encontrou nos seus eventos, ou as decisões que uma Local API do [CrowdSec](/docs/integrations/crowdsec) mantém.

:::cards
- [Adicione uma lista gratuita](#adicione-uma-lista-gratuita): Feodo Tracker, Emerging Threats e os nós de saída do Tor, com um clique.
- [Assine um feed](#assine-um-feed): O endereço de uma lista, uma coleção TAXII, uma conexão do Google SecOps ou uma Local API do CrowdSec.
- [O que é ingerido](#o-que-é-ingerido): Os padrões de indicador que o OneUptime guarda, incluindo intervalos de endereços, e por quanto tempo.
- [Como as correspondências são encontradas](#como-as-correspondências-são-encontradas): Marcadas na chegada dos eventos e comparadas a cada minuto.
- [Níveis de ameaça](#níveis-de-ameaça): Como a confiança de um indicador vira uma gravidade.
:::

## Como funciona

```mermaid title="De um feed a um alerta"
flowchart TB
    taxii["Uma lista, uma<br/>coleção TAXII,<br/>Google SecOps<br/>ou CrowdSec"] -->|"Lidos no<br/>intervalo do feed"| indicators["Indicadores: IPs e<br/>intervalos, domínios,<br/>URLs, e-mails, hashes"]
    events["Novos eventos<br/>de segurança"] --> tag["Marcados na chegada<br/>com atributos<br/>threat.*"]
    indicators --> tag
    indicators --> match["Comparados a cada<br/>minuto com os<br/>eventos recentes"]
    match --> act["Um caso, um alerta,<br/>um incidente opcional<br/>e um achado"]
```

## Antes de começar

- Para uma lista, um endereço `https` que baixe um arquivo de texto com um indicador por linha, livremente ou com um usuário e uma senha.
- Para um feed TAXII, um servidor TAXII 2.1 que publique objetos STIX 2.1 do tipo `indicator`, e o ID da coleção a consultar. Um feed TAXII faz login de forma anônima, com um token bearer ou com autenticação HTTP básica.
- Para um feed do Google SecOps, uma [conexão do Google SecOps](/docs/integrations/google-secops#configurar-o-conector-gerenciado) cuja conta de serviço possa pesquisar correspondências de indicadores: o papel `roles/chronicle.viewer` pode.
- Para um feed do CrowdSec, uma Local API do CrowdSec que o OneUptime consiga alcançar, e a chave de API de um bouncer exclusivo do OneUptime: veja [Ler as decisões do CrowdSec](/docs/integrations/crowdsec#ler-as-decisões-do-crowdsec).
- Servidores que exigem um certificado de cliente TLS (TLS mútuo), como o CISA AIS, não são suportados. O servidor ATT&CK público da MITRE publica técnicas e grupos em vez de indicadores, então um feed apontado para ele fica vazio.
- Um papel que possa criar feeds: Proprietário do projeto, Administrador do projeto, Administrador de segurança ou Membro de segurança. Visualizador de segurança pode ler feeds e indicadores. Veja [Papéis](/docs/permissions/reference#funções).

## Adicione uma lista gratuita

O cartão **Listas gratuitas** em **Inteligência de ameaças** adiciona uma lista de bloqueio gratuita com um clique: clique em **Adicionar lista** em uma lista, e o OneUptime cria um feed que a baixa no cronograma da lista. Uma lista que o projeto já lê mostra **Adicionado**.

| Lista | Publicada por | Leitura | Confiança | Uma correspondência abre |
| --- | --- | --- | --- | --- |
| Servidores C2 de botnets do Feodo Tracker | abuse.ch | A cada hora | 90, Critical | Um caso e um alerta |
| Hosts comprometidos do Emerging Threats | Proofpoint Emerging Threats | Todo dia | 70, High | Um caso e um alerta |
| Nós de saída do Tor | The Tor Project | A cada hora | 30, Low | Um caso |

O bloco de cada lista leva aos seus termos: o Feodo Tracker é livre para qualquer uso (CC0), e a lista do Emerging Threats tem licença BSD. Um feed adicionado de uma lista é editado e excluído como qualquer outro.

## Assine um feed

:::steps
### Abra Threat Intel

Abra **Produtos → Eventos de segurança → Detecções → Inteligência de ameaças**.

### Crie o feed

Clique em **Criar: Feed de inteligência de ameaças** e escolha a **Origem** dele: **Lista de indicadores**, **Coleção TAXII**, **Google SecOps** ou **Decisões do CrowdSec**. A etapa seguinte pede só essa origem: a **URL da lista** e o **Login** de uma lista, o **Servidor TAXII** e o **Login** de uma coleção, a **Conexão do Google SecOps**, ou a **URL da Local API** e a **Chave de API do bouncer** do CrowdSec. **Ao corresponder** vem por último. Os campos estão na tabela abaixo.

### Confira a primeira consulta

Em um ou dois minutos, a linha do feed mostra **Última consulta**, e **Resumo da última consulta** diz o que a consulta trouxe. Os indicadores aparecem na tabela **Indicadores**, abaixo dos feeds.
:::

| Campo | O que informar |
| --- | --- |
| **Origem** | De onde vêm os indicadores. É definida quando o feed é criado: um feed de outra origem é um feed novo. |
| **URL da lista** | Para uma lista: o endereço `https` de um arquivo de texto com um endereço IP ou intervalo, domínio, URL ou hash de arquivo por linha. |
| **Confiança** | Para uma lista ou o CrowdSec: o quanto a origem é confiável, de 1 a 100. Cada um dos indicadores dela recebe esse valor, e ele define o [nível de ameaça](#níveis-de-ameaça); vazio é Medium. |
| **Conexão do Google SecOps** | Para o Google SecOps: a conexão cuja chave lê os indicadores que o Google SecOps encontrou. **Conectar Google SecOps** abre **Conexões** quando não há nenhuma. |
| **URL da Local API** | Para o CrowdSec: onde o OneUptime alcança a Local API dele, como o `api_url` de um bouncer, por exemplo `http://127.0.0.1:8080`. Use `https` sempre que a conexão atravessar uma rede. |
| **Chave de API do bouncer** | Para o CrowdSec: a chave que `sudo cscli bouncers add oneuptime-threat-intel` mostra, para um bouncer exclusivo do OneUptime. |
| **URL raiz da API TAXII** | A raiz da API TAXII 2.1 do servidor, como `https://taxii.example.com/api1/`. As coleções ficam endereçadas abaixo dela. |
| **ID da coleção** | A coleção que publica os indicadores. |
| **Intervalo de consulta (minutos)** | Com que frequência ler a origem: de 1 a 1440 minutos, 60 por padrão e 5 para o CrowdSec. Uma lista é lida no máximo a cada 15 minutos. |
| **Confiança mínima** | Para uma coleção TAXII ou o Google SecOps: os indicadores com uma confiança menor são ignorados, de 0 a 100, e 0 guarda tudo. Indicadores sem confiança sempre passam. |
| **Login** | Como o OneUptime faz login: **Sem login** para uma lista ou coleção pública, **Token bearer** para um token do operador de uma coleção, ou **Usuário e senha** para autenticação HTTP básica. |
| **Token de API**, **Usuário de Basic Auth** e **Senha de Basic Auth** | Pedidos só para o login escolhido. |
| **Abrir um caso ao corresponder** | Ativado por padrão: cada evento que cita um indicador abre um [caso](/docs/telemetry/security-cases) sobre ele, ou entra no caso aberto que já trata dele. |
| **Alertas e incidentes** | **Criar um alerta** por padrão: cada indicador correspondente abre um alerta. |
| **Severidade do alerta** | A severidade de cada alerta que este feed abre. Deixe vazio para usar o nível de ameaça de cada indicador. |
| **Declarar um incidente** ou **Ambos** | Em **Alertas e incidentes**. Os incidentes acionam o escalonamento de plantão, os SLAs e as páginas de status, e para correspondências de indicadores os alertas costumam bastar. |
| **Severidade do incidente** | Como **Severidade do alerta**, para incidentes. |
| **Gravar Detection Finding ao corresponder** | Ativado por padrão: cada correspondência grava um achado no fluxo de eventos. |

Os tokens, as chaves e as senhas de um feed são criptografados e nunca mais são exibidos depois de salvos. Para trocá-los, escolha **Atualizar credenciais** na linha do feed e depois **Token bearer**, **Usuário e senha** ou **Sem login**, que apaga o que está salvo: a sua escolha substitui o login do feed, então salvar um token apaga uma senha salva, e vice-versa. Uma lista não oferece token. Em um feed do CrowdSec, **Atualizar credenciais** pede só uma nova **Chave de API do bouncer**, e a próxima consulta dele lê todas as decisões de novo. Uma credencial salva só é enviada para o endereço para o qual foi informada: alterar o endereço faz com que ela seja pedida novamente.

### Como um feed é consultado

Cada consulta pede os objetos adicionados desde a anterior, pelo cursor TAXII `added_after`, e lê até 10 páginas de 500 objetos. Uma coleção grande, portanto, sincroniza ao longo de várias consultas: **Resumo da última consulta** diz quando ainda há páginas. Para terminar mais cedo uma grande primeira sincronização, diminua o **Intervalo de consulta (minutos)**, até 1, até ela se atualizar.

As consultas se identificam com o user agent `OneUptime/<version> (+https://oneuptime.com)`. Se o firewall do fornecedor responder `403`, peça a ele que o permita: muitos firewalls bloqueiam requisições que parecem um script sem nome.

Um feed desativado não é consultado nem comparado. Os indicadores que ele já tem continuam marcando eventos novos até expirarem. Quando você exclui um feed, os indicadores dele também deixam de corresponder.

### Como uma lista é lida

- Cada consulta baixa a lista inteira e a lê uma linha por vez: o primeiro valor de uma linha, até um espaço, tabulação, vírgula ou ponto e vírgula. Linhas que começam com `#`, `;` ou `//` são comentários, e a porta depois de um endereço ou domínio é descartada. Um intervalo de endereços como `198.51.100.0/24` é um único indicador, ao qual corresponde cada endereço dentro dele: veja [Intervalos de endereços](#intervalos-de-endereços).
- Um valor continua sendo um indicador ativo por 2 dias depois da consulta que o leu por último, e um valor que a lista remove deixa de corresponder na consulta seguinte. Uma lista que não mudou é gravada de novo uma vez por dia.
- Uma lista tem no máximo 50.000 indicadores. **Resumo da última consulta** diz quantos foram lidos e quantos deles são intervalos de endereços, quantas linhas foram ignoradas, e quantos ficaram de fora.
- O endereço precisa usar `https` e segue as mesmas regras de saída de uma conexão: no OneUptime Cloud, um endereço privado é recusado.
- Uma lista protegida por login é pedida com **Usuário e senha**, como autenticação HTTP básica, nunca no endereço dela. O CrowdSec Console serve assim as listas de bloqueio que você assina: veja [Ler as listas de bloqueio do CrowdSec](/docs/integrations/crowdsec#ler-as-listas-de-bloqueio-do-crowdsec).

### Como o Google SecOps é lido

- Cada consulta lê as correspondências de indicadores que o Google SecOps registrou desde a consulta anterior, com os atributos da Mandiant: o domínio, endereço ou hash de arquivo correspondente, a confiança, a categoria e as campanhas e os atores a que ele está ligado. A primeira consulta lê os últimos 7 dias.
- Um indicador fica ativo por 30 dias depois que o Google SecOps o viu pela última vez, ou até a origem dele dizer que deixou de estar ativo, e um que um analista silenciou no Google SecOps deixa de corresponder aqui também.
- Uma correspondência que o Google SecOps marca como violação ativa é Critical, e uma de alta prioridade é no mínimo High.

### Como as decisões do CrowdSec são lidas

- O feed lê o fluxo de decisões da Local API, `GET /v1/decisions/stream`, como um dos bouncers dela: todas as decisões em vigor na primeira consulta e uma vez a cada 24 horas, e entre elas o que mudou desde a última consulta.
- Cada decisão é um indicador, um endereço ou um intervalo, até a decisão terminar. Uma excluída no CrowdSec, com `cscli decisions delete`, deixa de corresponder na próxima consulta.
- Todas as decisões são lidas, incluindo as da lista de bloqueio da comunidade e as do Console, menos os próprios banimentos do OneUptime ([Bloquear endereços com o CrowdSec](/docs/integrations/crowdsec#bloquear-endereços-com-o-crowdsec)): um bloqueio nunca volta como inteligência.
- Uma consulta que falha, uma nova **URL da Local API** e uma nova **Chave de API do bouncer** fazem, cada uma, a próxima consulta ler todas as decisões de novo, para que nada do que o CrowdSec enviou se perca.
- **Resumo da última consulta** diz se a consulta leu todas as decisões ou o que mudou, quantos indicadores ela leu e descartou, e o que ignorou.

## O que é ingerido

De uma coleção TAXII, o OneUptime guarda os objetos STIX do tipo `indicator` cujo padrão é uma igualdade simples sobre um destes tipos. Uma lista e o Google SecOps dão os mesmos tipos:

| Tipo | Padrão de exemplo |
| --- | --- |
| Endereço IPv4 (`ipv4-addr`) | `[ipv4-addr:value = '198.51.100.7']` |
| Endereço IPv6 (`ipv6-addr`) | `[ipv6-addr:value = '2001:db8::7']` |
| Nome de domínio (`domain-name`) | `[domain-name:value = 'evil.example']` |
| URL (`url`) | `[url:value = 'http://evil.example/payload']` |
| Endereço de e-mail (`email-addr`) | `[email-addr:value = 'billing@evil.example']` |
| Hash de arquivo, SHA-256 (`file-hash-sha256`) | `[file:hashes.'SHA-256' = 'e3b0…b855']` |
| Hash de arquivo, SHA-1 (`file-hash-sha1`) | `[file:hashes.'SHA-1' = 'da39…0709']` |
| Hash de arquivo, MD5 (`file-hash-md5`) | `[file:hashes.MD5 = 'd41d…427e']` |

Comparações unidas com `OR`, dentro de um `[...]` ou entre vários, servem, e cada valor vira um indicador próprio:

```text
[domain-name:value = 'evil.example' OR domain-name:value = 'evil2.example']
[ipv4-addr:value = '198.51.100.7'] OR [url:value = 'http://evil.example/x']
```

Qualquer outro padrão, com `AND`, `FOLLOWEDBY`, `NOT`, `LIKE`, `MATCHES`, `ISSUPERSET`, um qualificador de tempo como `WITHIN` ou outro tipo de objeto, é ignorado por inteiro e contado como não suportado em **Resumo da última consulta**. Traduzir só uma parte de um padrão `AND` corresponderia a muito mais do que o autor do feed pretendia.

### Intervalos de endereços

Um indicador pode nomear um intervalo de endereços IPv4 ou IPv6: o `198.51.100.0/24` de uma lista, uma decisão do CrowdSec sobre um intervalo, ou um padrão STIX escrito de qualquer uma das duas formas como o STIX escreve um:

```text
[ipv4-addr:value ISSUBSET '198.51.100.0/24']
[ipv6-addr:value = '2001:db8::/32']
```

- Cada endereço dentro do intervalo corresponde a ele, com a própria confiança do intervalo, exatamente enquanto o intervalo estiver ativo: do seu `valid_from` até o seu `valid_until`, ou até ele ser revogado ou a lista o remover. Os endereços dentro dele não têm validade própria.
- Um endereço que também está listado sozinho, ou também dentro de um intervalo mais estreito, é uma correspondência de cada indicador. Onde um deles precisa ser escolhido, na marcação que um evento recebe ao chegar, vence o de maior confiança, e entre dois de mesma confiança o mais estreito: o próprio endereço antes de um intervalo, um `/24` antes do `/16` ao redor dele.
- Um intervalo é guardado escrito de uma só forma, o primeiro endereço e o comprimento, então `198.51.100.77/24` é `198.51.100.0/24` e `2001:DB8:0:0::/32` é `2001:db8::/32`. Um intervalo de um só endereço, como `/32`, é esse endereço. Um endereço IPv4 que um evento escreve como IPv6, como `::ffff:198.51.100.9`, é o endereço IPv4.
- Um intervalo mais amplo que `/8` para IPv4, ou `/16` para IPv6, corresponderia a uma grande parte da internet: ele é ignorado, contado em **Resumo da última consulta** e nunca comparado.
- O alerta, o caso e a descoberta de um intervalo nomeiam os endereços dentro dele que os seus eventos nomearam, e são esses endereços que um playbook trata e cujo risco aumenta.

### Por quanto tempo um indicador fica ativo

- Um indicador corresponde do seu `valid_from` até o seu `valid_until`. Sem `valid_until`, ele fica ativo por 365 dias a partir de `valid_from`, e consultá-lo de novo não estende isso.
- Um indicador revogado, ou atualizado com um `valid_until` no passado, deixa de corresponder assim que a atualização é consultada. O mesmo vale para um valor que o fornecedor tira de um padrão atualizado.
- Quando você muda a **Confiança mínima** ou a **Confiança** de um feed, ele lê a fonte de novo desde o início, e o novo valor vale para todos os indicadores dele. Os que ficam abaixo do novo mínimo deixam de corresponder.
- Os valores são guardados em minúsculas e comparados sem diferenciar maiúsculas.

A tabela **Indicadores** lista os indicadores como estão guardados, com um **Status** de **Ativo**, **Expirado** ou **Revogado**. Um indicador consultado de novo pode aparecer duas vezes por um tempo, e uma linha expirada ou revogada continua listada até a limpeza do armazenamento removê-la, até cerca de um mês depois de expirar. A comparação sempre verifica validade e revogação, então uma linha assim nunca corresponde.

## Como as correspondências são encontradas

### Marcados na chegada

Cada evento de segurança que chega, pela API de ingestão ou por uma conexão, é comparado com os seus indicadores ativos antes de ser salvo. Quando um dos observables dele (os IPs, hosts, domínios, hashes e usuários extraídos do evento) é igual ao valor de um indicador, ou é um endereço dentro do intervalo de um indicador, o evento recebe estes atributos:

| Atributo | Valor |
| --- | --- |
| `threat.matched` | Sempre `"true"` em um evento marcado |
| `threat.indicator_id` | O ID do indicador STIX, `list` ou `google-secops` para essas origens, ou `crowdsec-decision:<id>` para uma decisão do CrowdSec |
| `threat.indicator_type` | O tipo do indicador, como `ipv4-addr` ou `file-hash-sha256` |
| `threat.indicator_value` | O valor correspondente, em minúsculas: o próprio intervalo para um endereço dentro dele |
| `threat.feed` / `threat.feed_id` | O feed de onde veio o indicador |
| `threat.confidence` | A confiança STIX do indicador |
| `threat.match_count` | Quantos observables do evento corresponderam a um indicador |

Quando vários indicadores correspondem a um evento, o de maior confiança preenche esses valores, e entre dois de mesma confiança o mais estreito. Eles são atributos comuns, então você pode pesquisá-los em **Eventos**, filtrar com eles os monitores de eventos de segurança e usá-los em regras de detecção:

```yaml title="threat-intel-logon.yml"
title: High-confidence indicator in a successful logon
level: critical
detection:
  selection:
    threat.matched: 'true'
    threat.confidence|gte: 80
    className: Authentication
    statusName: Success
  condition: selection
```

A marcação só conhece os indicadores que existem quando um evento chega: os eventos nunca são marcados de novo depois.

### Comparados a cada minuto

A cada minuto, os indicadores ativos de cada feed habilitado são comparados com os eventos que chegaram desde a verificação anterior do feed, até meio minuto atrás, mesmo que tenham ocorrido até um dia antes. Isso pega a inteligência que chegou depois que um evento foi marcado.

- A primeira verificação cobre os últimos 15 minutos. Depois de uma queda, as verificações recuperam no máximo as últimas 24 horas.
- Cada evento é verificado uma vez. A inteligência que chega depois disso só vale para eventos posteriores.
- Uma verificação que falha, porque seus eventos não puderam ser lidos ou um caso, um alerta ou um incidente não pôde ser gravado, é refeita a cada minuto e não abre nada duas vezes. O que é recusado três vezes, ou ainda falha depois de uma hora, é abandonado, e o **Último erro de correspondência** do feed diz por um dia o que falta.
- Um evento que chega mais de um dia depois de ocorrer é marcado na chegada, mas não é comparado.
- Enquanto eventos que chegaram esperam para ser guardados, as verificações esperam com eles, como fazem as execuções das regras de detecção: veja [Eventos de segurança](/docs/telemetry/security-events).
- Cada verificação registra cada valor de indicador correspondente como um Detection Finding, até 10.000 por feed. Alertas, incidentes e casos abrem para os 100 valores vistos no maior número de eventos; o restante compartilha um caso sobre o feed, e o **Último erro de correspondência** do feed diz quantos corresponderam.

### O que uma correspondência faz

- Um alerta, com o título `[Threat Intel] <feed name> — <indicator value>`, um por feed e valor enquanto estiver aberto. Depois de resolvido, a próxima correspondência abre um novo. Os alertas não são resolvidos automaticamente.
- Um incidente, só com **Declarar um incidente** ou **Ambos** em **Alertas e incidentes**, deduplicado da mesma forma.
- Um achado de inteligência de ameaças, com **Gravar Detection Finding ao corresponder**: um evento `Detection Finding` (classe OCSF 2004) do produto `OneUptime Threat Intel`, com o nível de ameaça do indicador como gravidade e estes atributos:

| Atributo | Valor |
| --- | --- |
| `oneuptime.threat.feed_id` / `oneuptime.threat.feed_name` | O feed |
| `oneuptime.threat.indicator_id` | O ID do indicador STIX, `list` ou `google-secops` para essas origens, ou `crowdsec-decision:<id>` para uma decisão do CrowdSec |
| `oneuptime.threat.indicator_type` / `oneuptime.threat.indicator_value` | O que correspondeu |
| `oneuptime.threat.confidence` | A confiança do indicador |
| `oneuptime.threat.match_count` | Quantos eventos estão por trás deste achado |

Os próprios achados nunca são comparados, então uma correspondência não pode disparar outra.

## Níveis de ameaça

Os indicadores não têm nível Sigma: a `confidence` STIX deles define um nível de ameaça.

| Confiança do indicador | Nível de ameaça |
| --- | --- |
| De 90 a 100 | Critical |
| De 70 a 89 | High |
| De 40 a 69 | Medium |
| De 1 a 39 | Low |
| Sem pontuação (0 ou ausente) | Medium |

Um indicador sem pontuação conta como Medium: alguém ainda assim escolheu colocá-lo em um feed. O nível de ameaça é a gravidade do achado, e escolhe a severidade do alerta entre as severidades do seu projeto, nesta ordem:

1. A **Severidade do alerta** (ou **Severidade do incidente**) do feed, quando definida: ela vale para cada correspondência do feed.
2. A sua severidade com o nome do nível de ameaça, como High, sem diferenciar maiúsculas.
3. Por posição: Critical e High recebem a sua severidade mais alta, Medium e Low a mais baixa.

O nível de ameaça pertence a cada indicador, não ao feed, então um mesmo feed pode abrir um alerta Critical e um Low no mesmo minuto. **Confiança mínima** filtra pelo mesmo número: um mínimo de 70 guarda só os indicadores High e Critical, mais os sem pontuação, que sempre passam.

## Vigie as correspondências de um feed

A ação **Criar monitor** na linha de um feed abre um novo monitor de eventos de segurança que conta os achados do feed: classe de evento `Detection Finding`, filtrada pelo ID do feed em `oneuptime.threat.feed_id` (nunca pelo nome dele, que uma renomeação mudaria), na última hora. Use-o para uma rajada repentina de correspondências, ou para um feed normalmente movimentado que fica em silêncio.

## Retenção e cobrança

Os indicadores são configuração, não telemetria, e não são cobrados como dados ingeridos. Os achados que uma correspondência grava são eventos de segurança comuns, cobrados e mantidos como o resto: veja [Eventos de segurança](/docs/telemetry/security-events#retenção-e-cobrança).

## Solução de problemas

:::details Last Error aparece preenchido depois de uma consulta
`401` ou `403`: as credenciais estão erradas ou faltando; substitua-as com **Atualizar credenciais**. Um `403` também pode ser o firewall do fornecedor bloqueando o user agent. `404`: confira a **URL raiz da API TAXII**, que costuma terminar em um caminho como `/api1/`, e o **ID da coleção**. O erro some na próxima consulta bem-sucedida.
:::

:::details O feed é consultado, mas nenhum indicador aparece
Leia **Resumo da última consulta**. Nenhum objeto trazido: a coleção está vazia ou não publica indicadores. Padrões não suportados: o fornecedor usa recursos de padrão que esta página lista como ignorados. Abaixo da confiança mínima: diminua a **Confiança mínima**. Já inativos: o fornecedor enviou indicadores que já estavam revogados ou expirados.
:::

:::details Há indicadores, mas nada corresponde
A comparação confronta o valor de um indicador com os observables de um evento, não com cada campo: abra em **Eventos** um evento que você esperava que correspondesse e confira se os observables dele contêm o valor. Só correspondem os indicadores com o status **Ativo**. Se o **Status** do feed indicar **Falha na comparação**, **Ver erro** na linha dele mostra o motivo.
:::

:::details O Último erro de um feed de lista diz que o endereço respondeu com uma página web
A **URL da lista** abre uma página, como uma página de login ou de erro, e não a lista: abra-a em um navegador e copie o endereço do próprio arquivo. Uma lista cujo texto não tem nenhum endereço IP, domínio, URL ou hash de arquivo é recusada da mesma forma, e os indicadores do feed continuam como estavam.
:::

:::details O Último erro de um feed do Google SecOps diz HTTP 403
A conta de serviço da conexão não pode pesquisar correspondências de indicadores: conceda a ela `roles/chronicle.viewer`. Se a conexão foi excluída, o feed diz isso: edite-o e escolha outra **Conexão do Google SecOps**.
:::

:::details O Último erro de um feed do CrowdSec diz que a Local API recusou a chave de API do bouncer
A Local API não conhece nenhum bouncer com essa chave: adicione um com `sudo cscli bouncers add oneuptime-threat-intel` e salve a chave dele com **Atualizar credenciais**. `could not be reached` significa que a Local API escuta onde o OneUptime não consegue alcançá-la, `127.0.0.1` a menos que `api.server.listen_uri` diga outra coisa, e `HTTP 404`, que a **URL da Local API** não é a de uma Local API: é o endereço no `api_url` de um bouncer, sem `/v1`.
:::

:::details Uma correspondência não abriu um alerta
**Alertas e incidentes** está em **Declarar um incidente** ou **Nenhum**, ou ainda há um alerta aberto para o mesmo feed e valor, e as correspondências seguintes entram nele. Um projeto precisa de pelo menos uma severidade de alerta para que um feed abra alertas.
:::

## Próximos passos

:::cards
- [Eventos de segurança](/docs/telemetry/security-events): Envie eventos, pesquise-os e escreva regras de detecção.
- [Google SecOps](/docs/integrations/google-secops): Traga as detecções e os eventos do Chronicle.
- [CrowdSec](/docs/integrations/crowdsec): Leia as decisões dele como um feed, e bana nele os endereços da sua lista de bloqueio.
- [Referência de permissões](/docs/permissions/reference): Os papéis de segurança, e o que cada um pode fazer.
:::
