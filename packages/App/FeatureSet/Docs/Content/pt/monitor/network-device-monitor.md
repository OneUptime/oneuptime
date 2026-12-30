# Monitor de dispositivos de rede

Monitore switches, roteadores, firewalls, access points, PDUs, câmeras e impressoras: tudo o que tem um endereço na sua rede, fale SNMP ou não.

Adicione um dispositivo com o endereço dele e uma sonda, e a sonda envia ping a ele de acordo com um agendamento: o dispositivo ganha um status ativo ou fora do ar, um lugar no mapa da rede e um voto na saúde do seu site. Dê a ele credenciais SNMP e a mesma sonda também faz o walk SNMP: as interfaces e os ópticos dentro delas, o inventário de hardware, os vizinhos LLDP e CDP e os OIDs de saúde. Adicione um monitor, ou uma política de alertas para uma frota inteira, e as sondagens e os traps dele abrem incidentes e alertas.

:::cards
- [Adicionar um dispositivo](#adicionar-um-dispositivo-de-rede): O endereço e uma sonda, em uma única página.
- [Descobrir uma rede](#descobrir-dispositivos-com-uma-varredura-de-rede): Varra uma faixa de endereços e importe o que responder.
- [Ler dispositivos via SNMP](#credenciais-snmp-e-perfis-de-credenciais): Interfaces, ópticos, inventário e saúde.
- [Receber alertas](#alertas): Um monitor para um dispositivo, uma política para uma frota.
- [Ver o mapa](#topologia-da-rede): Vizinhos desenhados ao vivo, exportados em PDF.
- [Resolver um problema](#solução-de-problemas): Dispositivos pendentes, walks que falham, traps que não chegam.
:::

## Como funciona

```mermaid title="Como um dispositivo de rede é vigiado"
flowchart TB
    Probe["Sonda na rede<br/>do dispositivo"]
    Device["Dispositivo de rede"]
    Data["Status, métricas,<br/>interfaces, mapa"]
    Monitor["Monitor de<br/>dispositivo de rede"]
    Policy["Política de alertas"]
    Incident["Incidente ou alerta"]
    Probe -->|"Ping, a cada<br/>sondagem"| Device
    Probe -->|"Walk SNMP, com<br/>credenciais"| Device
    Device -->|"Traps<br/>SNMP"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Provisiona"| Monitor
    Monitor -->|"Critério atendido"| Incident
```

O dispositivo e o monitor fazem trabalhos diferentes:

| Parte | O que faz | Quando você precisa |
| --- | --- | --- |
| O dispositivo | A sonda dele o consulta no agendamento do próprio dispositivo. Cada sondagem registra a acessibilidade, o tempo de ida e volta do ping e a perda de pacotes; uma sondagem com credenciais SNMP também lê a identidade, as interfaces, os vizinhos e os OIDs de saúde do dispositivo. | Sempre: o dispositivo é o que você adiciona. |
| Um monitor | Avalia critérios sobre cada resultado de sondagem e cada trap do dispositivo, e abre incidentes e alertas. | Só para incidentes e alertas. Status, inventário, gráficos e o mapa não precisam de monitor. |

## Antes de começar

- **Uma sonda que consiga alcançar o dispositivo.** A sonda envia ping e faz o walk do dispositivo a partir da própria rede, então um dispositivo em um endereço privado precisa de uma [sonda personalizada](/docs/probe/custom-probe) dentro dessa rede: uma sonda na internet pública não consegue alcançá-lo.
- **SNMP, para ir além do ping.** Opcional. Uma community string v1 ou v2c, ou um usuário SNMPv3, configurados no dispositivo, com UDP 161 aberto a partir da sonda. Sem isso, o dispositivo só recebe ping.
- **Traps, syslog e fluxos.** Opcional. A sonda recebe traps SNMP em UDP 162, syslog em UDP e TCP 5140, e registros de fluxo em UDP 2055, 4739 e 6343, então libere essas portas dos seus dispositivos até a sonda.

## A visão geral da rede

**Rede → Visão geral** é onde a área de Rede abre, e ela começa pela resposta: uma frase que diz se a sua rede está saudável e, quando não está, o que está errado, a pior notícia primeiro.

| O que diz | Quando |
| --- | --- |
| **3 dispositivos estão fora do ar** | A sonda ou o monitor de um dispositivo não consegue alcançá-lo. |
| **2 sites precisam de atenção** | Todos os dispositivos respondem, mas a saúde de um site não está operacional. |
| **5 interfaces estão fora do ar** | Todos os dispositivos respondem, mas há portas apagadas. |
| **2 dispositivos não estão informando seus detalhes** | Respondem ao ping, mas o walk SNMP deles está falhando, então as interfaces e a saúde não são atualizadas: geralmente são as credenciais. |
| **Aguardando a primeira verificação** | Dispositivos foram adicionados e a sonda deles ainda não os verificou. |
| **Todos os 40 dispositivos estão ativos** | Todos os dispositivos respondem. Os dispositivos que ainda aguardam a primeira verificação são contados em uma linha própria. |

Abaixo dela, uma linha diz se alguma coisa abre um incidente quando um dispositivo cai: quantas [políticas de alertas](#políticas-de-alertas) estão ativas, ou um link **Configurar alertas** quando não há nenhuma. Os botões **Adicionar dispositivo** e **Discover Devices** ao lado abrem esses formulários, e os blocos e listas abaixo trazem o detalhe: dispositivos e sites que precisam de atenção, a frota por fabricante e as varreduras recentes.

Antes de qualquer coisa ser adicionada, a visão geral guia você por três etapas. **Coloque uma sonda na sua rede**: uma sonda faz ping e walk nos seus dispositivos de dentro da rede deles, então **Adicionar uma sonda** dá nome a uma, mostra o comando que a executa e acompanha a conexão dela. **Traga seus dispositivos**: **Descobrir dispositivos** varre uma faixa de endereços para você escolher o que adicionar, o melhor para uma rede inteira ou um site novo, e **Adicionar um único dispositivo** adiciona um pelo endereço IP ou nome do host. **Seja avisado quando um dispositivo cair**: **Configurar alertas** abre as [políticas de alertas](#políticas-de-alertas), onde a política recomendada está a um clique. No OneUptime Cloud, [adicionar uma sonda](/docs/probe/custom-probe) exige o plano Growth: abaixo dele, a etapa avisa e leva às suas configurações de cobrança, e as sondas da própria OneUptime na internet ainda podem verificar dispositivos com um endereço público.

O menu Rede mantém à vista o que você abre todos os dias: **Visão geral**, **Dispositivos**, **Sites**, **Mapa**, **Tráfego**, **Eventos** e **Descoberta**. O resto fica recolhido em seções, e uma seção se abre sozinha em qualquer uma das suas páginas:

| Seção | Páginas |
| --- | --- |
| **Topologia** | **Topologia do dispositivo**, **Dispositivos descobertos**, **Matriz de latência**, **Links do site**, **Links do dispositivo** |
| **Regras** | **Regras de importação automática**, **Regras de atribuição de sites**, **Regras de nomenclatura**, **Regras de proprietário**, **Regras de Rótulos**, **Regras de links**, **Registros de auditoria** |
| **Configurações** | **Políticas de alerta**, **Credenciais SNMP**, **Funções de dispositivo**, **Tipos de site**, **Nomes de endereço**, **Modelos de coleta de OID** |
| **Avançado** | **Walk SNMP**, **Dispositivos arquivados** |

## Adicionar um dispositivo de rede

:::steps
### Abrir a lista de dispositivos
Acesse **Rede → Dispositivos** e clique em **Adicionar dispositivo**. **Adicionar dispositivo** na **Visão geral** da Rede abre o mesmo formulário.

### Digitar o endereço do dispositivo
Em **Nome do host**, digite o endereço IP ou o nome do host. Deixe **Nome** vazio para que o dispositivo receba o nome do seu host.

### Conferir o site e a sonda
Escolha o **Site** em que o dispositivo está, se você usa sites. **Sonda** se preenche sozinha com a sonda padrão do site, ou com a única sonda personalizada do projeto; confirme que é uma sonda que consegue alcançar o dispositivo.

### Adicionar o dispositivo
Clique em **Adicionar dispositivo**. Em poucos minutos a sonda envia ping ao dispositivo e o status dele passa a **Operacional** ou **Inoperante**. Com credenciais SNMP, a visão geral dele também se preenche com a identidade, as interfaces e a saúde do dispositivo depois do primeiro walk bem-sucedido.
:::

O formulário é uma única página — o nome do host, um nome, o site e a sonda —, com **SNMP** e **Mais campos** recolhidos embaixo. Ele não pergunta nada sobre como o dispositivo é monitorado: todo dispositivo que você adiciona é consultado pela sua sonda, e a [substituição por monitor vinculado](#a-substituição-por-monitor-vinculado) fica na página **Configurações** do dispositivo para os poucos dispositivos que precisam dela.

Os detalhes de um dispositivo — nome, descrição, função, site, rótulos e endereços — são editados depois em um só lugar: o cartão **Device Settings** da página **Configurações** dele. O cartão **Detalhes do dispositivo** na visão geral os mostra, com um link **Editar nas configurações**.

### O dispositivo

| Campo | Descrição | Obrigatório |
| --- | --- | --- |
| Nome do host | O endereço IP ou nome do host para o qual a sonda envia ping, e do qual faz o walk SNMP quando o dispositivo tem credenciais. | Sim |
| Nome | Um nome amigável, como core-switch-01. Deixe vazio e o dispositivo recebe o nome do seu host. A API faz o mesmo: um dispositivo criado sem nome recebe o nome do seu host. | Não |
| Site | O [site de rede](/docs/monitor/network-sites) em que o dispositivo está. A saúde do site é resumida a partir dos seus dispositivos e monitores, e um site com uma sonda padrão preenche a sonda abaixo. | Não |
| Sonda | A sonda que envia ping a este dispositivo, faz o walk SNMP quando ele tem credenciais e recebe os traps, o syslog e os [registros de fluxo](/docs/monitor/network-traffic) dele. Ela precisa alcançar o dispositivo diretamente: uma sonda na internet pública não alcança um endereço privado. | Sim |

**Sonda** se preenche sozinha quando pode: um projeto com exatamente uma sonda personalizada começa com ela, e escolher um site a substitui pela [sonda padrão do site](/docs/monitor/network-sites#padrões-de-monitoramento). Ela nunca sobrescreve uma sonda que você escolheu. Defina uma sonda padrão nos seus sites e um dispositivo poderá ser adicionado só com o endereço. Um projeto sem sonda própria é avisado disso sob o campo: **Adicionar uma sonda** ao lado abre a caixa de diálogo da visão geral em uma nova aba, para que o formulário fique como você o deixou, e as sondas do projeto aparecem primeiro na lista, em **Suas sondas**.

### Mais campos (recolhidos)

| Campo | Descrição | Obrigatório |
| --- | --- | --- |
| Descrição | Texto livre. | Não |
| Device Role | Switch de núcleo, switch de acesso, firewall e assim por diante. Define o nível do dispositivo no mapa, a forma e o ícone com que o mapa o desenha, e delimita as políticas de alertas. | Não |
| Endereço MAC | O MAC do próprio dispositivo. O mapa o usa para colocar um dispositivo que não fala LLDP nem CDP na porta do switch que o aprendeu; veja [Dispositivos só com ping e a porta do switch deles](#dispositivos-só-com-ping-e-a-porta-do-switch-deles). Normalmente é aprendido para você a partir da tabela ARP de um roteador. | Não |
| Criar também um monitor Ping para incidentes | A sonda já envia ping ao dispositivo e dá um status a ele; um monitor Ping é o que transforma pings com falha em um incidente. Marque e um monitor é criado no nome do host e vinculado ao dispositivo ao salvar. Ele conta para o seu plano, e os incidentes dele ficam desativados até você ativá-los na página do monitor. | Não |

Marcar a caixa do monitor Ping mostra **Ping from probes**, as sondas do próprio monitor. Elas precisam alcançar a rede do dispositivo; deixe o campo vazio para usar as sondas padrão do projeto. Para alertar sobre muitos dispositivos de uma vez, use [políticas de alertas](#políticas-de-alertas).

### SNMP (recolhido, opcional)

Deixe recolhido e o dispositivo só recebe ping: a seção recolhida diz isso em uma frase. O dispositivo ainda ganha um status a partir da primeira sondagem e continua no seu site e no mapa, mas não tem interfaces, inventário nem OIDs de saúde até ter credenciais. Abra a seção para digitar uma community string ou um usuário v3, ou para escolher um perfil de credenciais salvo.

:::tabs
@tab SNMP v1 / v2c
| Campo | Descrição | Obrigatório |
| --- | --- | --- |
| Versão SNMP | V1, V2c ou V3. | Sim, começa em V2c |
| SNMP Community String | A community string v1 ou v2c, como `public`. | Não: vazia significa só ping |
| SNMP Port | A porta UDP em que o agente escuta. Se ficar em 161, vale a porta do perfil de credenciais que o dispositivo usa. | Não, 161 por padrão |
| SNMP Credential Profile | Um conjunto de credenciais salvo para usar no lugar de digitar credenciais aqui. | Não |
@tab SNMPv3
| Campo | Descrição | Obrigatório |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; ou Auth, Priv. | Sim |
| SNMP v3 Username | O nome de segurança (usuário) configurado no dispositivo. | Sim: vazio significa só ping |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 ou SHA-512. | Com autenticação |
| SNMP v3 Authentication Key | A frase secreta de autenticação. | Com autenticação |
| SNMP v3 Privacy Protocol | DES, AES ou AES-256. | Com privacidade |
| SNMP v3 Privacy Key | A frase secreta de privacidade (criptografia). | Com privacidade |
| SNMP v3 Context | Somente para um agente que responde por vários dispositivos em um mesmo endereço, cada um em seu próprio contexto: o `VF:128` de um switch lógico da Brocade. | Não |
:::

As credenciais digitadas no dispositivo prevalecem sobre um perfil de credenciais escolhido ao lado delas, e o site do dispositivo também pode ter um perfil padrão. As credenciais de um perfil são criptografadas em repouso. As credenciais digitadas em um dispositivo também são criptografadas em repouso e protegidas pelas mesmas permissões de leitura.

## Alterar muitos dispositivos de uma vez

Uma varredura de descoberta da rede de um cliente traz dezenas de dispositivos que pertencem a um só site, compartilham uma função e vêm de um só fabricante. Você não abre um por um: selecione-os na lista **Dispositivos**, marcando linhas ou selecionando todos os dispositivos que os filtros encontram, e abra **Ações em massa**.

| Ação | O que faz |
| --- | --- |
| **Definir site** / **Remover do site** | Move cada dispositivo selecionado para o site que você escolher, onde ele conta para a saúde do site; um dispositivo sem sonda própria assume a sonda padrão do site. **Remover do site** os tira dos seus sites. Um dispositivo que uma regra de atribuição de site encontra volta para o site da regra na próxima sondagem, então, para os dispositivos que a descoberta continua encontrando, adicione uma regra em **Rede → Regras → Regras de atribuição de sites**; a caixa de diálogo **Definir site** leva até lá. |
| **Definir função do dispositivo** / **Remover função do dispositivo** | Dá a mesma função a cada dispositivo selecionado, como os vinte switches que são todos "Access Switch". As funções são as do projeto, em **Rede → Configurações → Funções de dispositivo**, para onde a caixa de diálogo leva. **Remover função do dispositivo** volta a deduzir a função de cada dispositivo a partir da identidade SNMP dele. |
| **Criar monitores** | Dá a cada dispositivo selecionado um monitor do modelo que você escolher, como faz uma importação: o monitor de um modelo de dispositivo de rede lê as consultas do dispositivo, e o de um modelo Ping, IP, Porta ou NTP verifica o próprio endereço do dispositivo. Um dispositivo que já tem um monitor desse modelo, ou um do mesmo tipo que verifica a mesma coisa, o mantém e não recebe um segundo. |
| **Aplicar modelo do fabricante** | Adiciona os OIDs de saúde e as tabelas SNMP de um [modelo do fabricante](#modelos-de-saúde-dos-fabricantes) a cada dispositivo selecionado. **De acordo com o fabricante de cada dispositivo**, a primeira opção da caixa de diálogo, escolhe o modelo de cada dispositivo a partir do que o walk SNMP dele informa, para que uma seleção mista receba o modelo certo em todo lugar; ou escolha um único modelo para todos. |

Cada ação é uma caixa de diálogo e um salvamento para a seleção inteira, e cada dispositivo passa pelas mesmas verificações de uma edição na própria página de Configurações: permissões, o escopo de rótulos e de proprietários da sua função e os limites do que um dispositivo pode coletar.

**Aplicar modelo do fabricante** mostra o que vai fazer antes de fazer qualquer coisa: quantos dispositivos recebem qual modelo, e quantos ele deixa como estão e por quê. Ele acrescenta ao que cada dispositivo já coleta e não remove nada, e um dispositivo que já tem tudo o que o modelo traz não é regravado. Ele deixa como estão um dispositivo baseado em monitor (nada o consulta), um dispositivo vinculado a um [OID Collection Template](#modelos-de-coleta-de-oid) (o modelo decide o que ele coleta, então adicione lá os OIDs do fabricante) e, na correspondência, um dispositivo que ainda não passou por walk SNMP ou cujo fabricante não tem modelo.

**Criar monitores** roda no servidor, até 5.000 dispositivos por vez, e fechar a caixa de diálogo não o interrompe. A caixa de diálogo conta os monitores à medida que cada um é criado, encontrado já existente ou falha, e **Parar** interrompe a execução depois do dispositivo que está recebendo o seu monitor. **Tentar novamente** tenta de novo apenas os dispositivos que falharam, e executá-lo de novo nos mesmos dispositivos não cria nada duas vezes. Um dispositivo que recebe o status de um monitor vinculado a ele não recebe um monitor de dispositivo de rede, porque nada o consulta. Cada monitor conta para o seu plano: um plano sem espaço sobrando não deixa a execução começar, e quando ele enche no meio do caminho, os dispositivos restantes são listados como sem monitor, com o motivo, para tentar de novo quando houver espaço.

Quando uma ação termina, ela lista quantos dispositivos mudaram, quais falharam e por quê — um dispositivo que a sua função não pode editar, uma lista acima do limite — e quais não mudaram e por quê: um dispositivo que já estava naquele site ou função, ou um que o modelo do fabricante deixa como está.

As demais ações em massa são tratadas onde fazem sentido: **Set OID Collection Template** em [OID Collection Templates](#modelos-de-coleta-de-oid), **Walk SNMP** em [Walk de muitos dispositivos de uma vez](#walk-de-muitos-dispositivos-de-uma-vez), **Set SNMP Credential Profile**, **Switch to Probe Polling** e **Create Ping Monitors** em [Em massa](#em-massa), e **Shorten Names to Hostname** em [Como os dispositivos descobertos recebem nome](#como-os-dispositivos-descobertos-recebem-nome).

## O que uma sondagem realmente faz

Toda sondagem de um dispositivo consultado pela sonda é um ping. Quando o dispositivo tem credenciais SNMP utilizáveis, a sonda também executa um walk SNMP completo. Os dois correm lado a lado e o walk nunca espera o ping, então um equipamento SNMP atrás de uma ACL que descarta ICMP continua aparecendo como **Operacional**.

A sonda faz o ping dos dispositivos IPv4 cujas sondagens começam juntas a partir de um único processo `fping`, com os dois ecos com um segundo de intervalo que o `ping` enviaria a cada um. Um dispositivo que não responde a nenhum recebe um novo ping do `ping` do sistema operacional, que informa o motivo. Os dispositivos indicados por um nome de host ou um endereço IPv6, e todos os dispositivos de uma sonda sem `fping`, recebem o ping do `ping`, o que custa mais CPU à sonda.

Uma sonda que não consegue enviar pings se conecta em vez disso à porta TCP `80` do dispositivo. Um dispositivo que aceita ou recusa a conexão está **Operacional**, e um que já respondeu ali e agora está em silêncio está **Inoperante**. O silêncio de um dispositivo que nunca respondeu ali não diz nada, pois ninguém enviou ping a ele: com credenciais SNMP, o walk decide sozinho, e sem elas o dispositivo mantém o status que tinha, seus monitores não são avaliados e, após 15 minutos, os responsáveis por eles são avisados. Sem pings, o tempo de ida e volta e a perda de pacotes não são medidos. Veja [O que uma sonda precisa para fazer ping](/docs/probe/custom-probe#o-que-uma-sonda-precisa-para-fazer-ping).

| Resultado | Dispositivo só com ping | Dispositivo com credenciais SNMP |
| --- | --- | --- |
| Status (Up ou Down) | Do ping | Do ping ou do walk: basta um dos dois responder |
| Tempo de ida e volta do ping e perda de pacotes | Registrados como métricas do dispositivo | Registrados como métricas do dispositivo |
| Tempo de resposta SNMP | — | O tempo do walk, nunca o do ping |
| Interfaces, vizinhos, endpoints | — | De um walk bem-sucedido |
| Identidade do sistema, fabricante, modelo, número de série | — | De um walk bem-sucedido |
| OIDs de saúde e tabelas SNMP | — | De um walk bem-sucedido |

Credenciais utilizáveis são um conjunto v1 ou v2c com uma community string, ou um conjunto v3 com um nome de usuário, encontrados pela [cadeia de credenciais](#credenciais-snmp-e-perfis-de-credenciais). Um conjunto vazio é ignorado, então um dispositivo nunca passa por walk com uma community padrão adivinhada.

A perda de pacotes reutiliza a série do [monitor Ping](/docs/monitor/ping-monitor), então ela é lida da mesma forma em todo o produto. O tempo de ida e volta tem uma série própria, `oneuptime.monitor.ping.round.trip.time`, porque em um dispositivo de rede o tempo de resposta simples é o do walk SNMP. A página **Métricas** do dispositivo mostra em gráficos a utilização das interfaces e os OIDs de saúde; o tempo de ida e volta da última hora aparece no painel do dispositivo no mapa.

### Dispositivos por site nos gráficos

Cada métrica de um dispositivo, também as das suas portas, dos seus OIDs e das suas tabelas SNMP, leva estes atributos:

| Atributo | O que ele indica |
| --- | --- |
| `networkDeviceId`, `deviceName` | O dispositivo |
| `probeId` | A sonda que fez a sondagem |
| `siteId`, `siteName` | O [site](/docs/monitor/network-sites) em que o dispositivo está |
| `siteCode` | O código desse site, quando ele tem um |

Assim, um só gráfico pode comparar os seus sites, e um site que você adicionar depois entra nele sozinho. Escolha `siteName` em **Agrupar por** no [Explorador de métricas](/docs/telemetry/metrics-explorer) ou no gráfico de um painel, ou escreva-o em [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

Um dispositivo que você move conta no novo site a partir da próxima sondagem, e um site que você renomeia continua como uma nova linha com o novo nome. `siteId` não muda, então filtre por ele onde um nome possa mudar. Um dispositivo sem site não tem nenhum dos três.

### "SNMP failing" não é "Down"

Um dispositivo que responde ao ping mas cujo walk falha está **Operacional**, marcado com **SNMP failing**, e as duas metades importam:

- Ele está ativo porque algo responde naquele endereço. Pintá-lo de vermelho colocaria na sua contagem de incidentes um dispositivo que está funcionando bem.
- Ele está com SNMP failing porque as interfaces, o inventário e os OIDs de saúde dele pararam de ser atualizados, quase sempre por causa de credenciais, de um agente SNMP desativado ou de uma ACL. Nada mais na página diria a você que os números estão congelados.

Um dispositivo cujo ping e cujo walk falham é simplesmente **Inoperante**, então a marcação só aparece ao lado de um status verde.

Os monitores distinguem os dois casos da mesma forma. **Dispositivo acessível (ICMP)** avalia o ping da sondagem por si só, e um novo monitor de dispositivo de rede gera um alerta, não um incidente, e continua online quando o SNMP falha em um dispositivo que responde ao ping: veja [Os critérios de um novo monitor](#os-critérios-de-um-novo-monitor).

### Lendo o status de um dispositivo

Todo lugar que mostra um dispositivo — a lista Dispositivos, a página Dispositivos de um site, a visão geral, o mapa — usa os mesmos três veredictos e os mesmos qualificadores ao lado deles.

| Veredicto | Significa |
| --- | --- |
| **Operacional** | A última sondagem (ping ou SNMP), ou o monitor vinculado, alcançou o dispositivo. |
| **Inoperante** | A última sondagem (ping ou SNMP), ou o monitor vinculado, não conseguiu alcançar o dispositivo. |
| **Pendente** | Sem veredicto: nunca consultado, sondagem desativada, sem sonda atribuída, sem monitor vinculado, ou o monitor vinculado está desligado ou arquivado. |

| Qualificador | Aparece quando | O que fazer |
| --- | --- | --- |
| **Desatualizado** | Nenhuma sondagem foi tentada há bem mais tempo que o intervalo do dispositivo. | Confira se a sonda do dispositivo está online e dando conta da sua frota. Enquanto a sonda dele está atrasada, os monitores do dispositivo mantêm o status até a sondagem dele chegar. |
| **Consulta desativada** | A sondagem do dispositivo está desativada, então nada o verifica: ele não tem status, e o site dele o deixa de fora. | Ative de novo **Polling Enabled**; o dispositivo volta a ter status depois da próxima sondagem. |
| **Nenhuma sonda** | O dispositivo é consultado pela sonda, mas não tem uma. | Atribua uma sonda que consiga alcançá-lo; até lá nada o consulta. |
| **Sem monitor** | O dispositivo usa a [substituição por monitor vinculado](#a-substituição-por-monitor-vinculado) e nada está vinculado. | Vincule um monitor, ou volte a sondagem pela sonda. |
| **SNMP failing** | Ativo no ping, mas o último walk SNMP falhou. | Confira as credenciais, o agente SNMP ou uma ACL. |
| **Monitoramento desligado** | O monitoramento do monitor vinculado está desligado, então o dispositivo mostra **Pendente** em vez do status em que o monitor ficou. | Volte a ligar o monitoramento do monitor, ou vincule outro monitor. |
| **Monitor arquivado** | O monitor vinculado está arquivado, então o dispositivo mostra **Pendente** em vez do status em que o monitor ficou. | Desarquive o monitor, ou vincule outro monitor. |

A lista **Dispositivos** tem um filtro **SNMP** com três valores: **OK** (o último walk deu certo), **Com falha** (o último walk falhou) e **Not configured** (só ping, sem credenciais, ou nunca consultado). "Quais dispositivos têm credenciais que pararam de funcionar" está a um clique. A coluna **Interfaces (no ar / fora do ar)** da lista mostra **Sem SNMP** em vez de `0 / 0` para um dispositivo que recebe ping e nunca passa por walk: zero portas funcionando seria outra afirmação, e errada. Ela mostra **Não lido** quando **Walk Interfaces** está desativado, e um travessão quando ninguém consulta o dispositivo.

## Credenciais SNMP e perfis de credenciais

Um dispositivo passa por walk com o primeiro conjunto de credenciais utilizável encontrado nesta ordem, e a busca para no primeiro encontrado:

```mermaid title="Quais credenciais um walk usa"
flowchart TB
    Own{"Credenciais<br/>digitadas no<br/>dispositivo?"}
    Profile{"Um perfil de<br/>credenciais no<br/>dispositivo?"}
    Site{"Um perfil<br/>padrão no<br/>site dele?"}
    WalkOwn["Walk com as do<br/>próprio dispositivo"]
    WalkProfile["Walk com<br/>esse perfil"]
    WalkSite["Walk com o<br/>perfil do site"]
    PingOnly["Só ping"]
    Own --->|"Sim"| WalkOwn
    Own -->|"Não"| Profile
    Profile --->|"Sim"| WalkProfile
    Profile -->|"Não"| Site
    Site --->|"Sim"| WalkSite
    Site -->|"Não"| PingOnly
```

A etapa do site lê o próprio site do dispositivo e nada além: um dispositivo em uma unidade não assume um perfil definido na região acima dela. Já a sonda padrão de um site desce pela árvore, porque uma sonda é copiada uma vez para o dispositivo, enquanto as credenciais são lidas de novo a cada sondagem; [Sites de rede](/docs/monitor/network-sites#padrões-de-monitoramento) tem os detalhes.

A **SNMP Port** é do dispositivo, não das credenciais dele, então vale com qualquer uma delas. Um dispositivo cuja porta fica em 161 passa por walk na porta do perfil de onde vêm as credenciais dele, e em 161 sem um perfil. A página **Configurações** dele diz qual é a porta.

### A página Credenciais SNMP

**Rede → Configurações → Credenciais SNMP** guarda os perfis de credenciais do projeto. Um perfil é um conjunto com nome — uma community string v1 ou v2c, ou um usuário v3 com seu nível de segurança, protocolos e chaves — para o qual apontam quantos dispositivos e sites você quiser. Nada é copiado para os dispositivos, então trocar uma community string é uma única edição aqui, e cada dispositivo que usa o perfil assume o novo valor na próxima sondagem.

Os segredos de um perfil são criptografados em repouso, e só as funções que podem ler as credenciais próprias de um dispositivo podem lê-los. Um dispositivo ou site que mostra o seu perfil mostra o nome e a versão do perfil, nunca os segredos.

Um perfil para o qual um dispositivo ou site ainda aponta não pode ser excluído: a exclusão é recusada com a contagem do que está no caminho. Mova esses dispositivos e sites para outro perfil, ou remova o perfil deles, e então exclua-o.

### Voltar um dispositivo a só ping

Na página **Configurações** do dispositivo, **Editar configurações** tem uma caixa **Ping only — clear this device's own SNMP credentials** na etapa **Credenciais SNMP**. Ela apaga a community string e o nome de usuário v3 do próprio dispositivo ao salvar. Ela existe porque esvaziar o campo certo não é óbvio: um dispositivo v3 continua passando por walk enquanto o nome de usuário existir, não importa o que mais você apague.

Apagar as credenciais próprias do dispositivo não apaga um perfil. Se o dispositivo ou o site dele ainda indicarem um, o dispositivo continua passando por walk com ele; remova também o perfil para que o dispositivo só receba ping.

### Em massa

Selecione dispositivos na lista **Dispositivos** e use:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: vincular um perfil a uma seleção, ou retirá-lo.
- **Switch to Probe Polling**: para dispositivos com a substituição por monitor vinculado. Escolha uma sonda, e cada dispositivo selecionado passa a receber ping no seu agendamento a partir daí, e walk quando tiver credenciais. Um monitor já vinculado continua vinculado; o status do dispositivo passa a vir da sonda.
- **Create Ping Monitors**: para dispositivos com a substituição por monitor vinculado, cria um monitor Ping no nome do host de cada dispositivo e o vincula, para que o dispositivo apareça como Up ou Down.

A página **Dispositivos** mostra um banner quando o projeto tem dispositivos com a substituição por monitor vinculado sem nada vinculado — dispositivos que nada consulta e sobre os quais nada informa — e leva à seleção que os corrige.

### Contextos SNMPv3

Um agente pode responder por vários dispositivos em um mesmo endereço, cada um em seu próprio contexto SNMPv3: um chassi Brocade com Virtual Fabrics responde por cada switch lógico no contexto `VF:` e seu ID de fabric. Adicione um dispositivo por switch lógico nesse endereço, com SNMP v3, e defina em cada um o **Contexto SNMP v3** na página **Configurações** dele; um dispositivo sem contexto é consultado no contexto padrão do agente. O contexto é do dispositivo, não das credenciais dele, então vale com qualquer perfil de credenciais que o dispositivo use. O mesmo vale para a **SNMP Port** dele, a menos que ela fique em 161.

Uma sonda anterior aos contextos SNMPv3 consultaria o contexto padrão no lugar, então, até ser atualizada, ela apenas faz ping em um dispositivo assim. Cada trap SNMPv3 também nomeia o seu contexto e dispara apenas no dispositivo consultado nesse contexto; uma trap em um contexto em que nenhum dispositivo é consultado é registrada como não associada.

## Padrões de monitoramento do site

Um [site de rede](/docs/monitor/network-sites#padrões-de-monitoramento) carrega dois padrões para os dispositivos dele. A **Sonda padrão** dele é copiada para um dispositivo criado no site, ou movido para ele, sem sonda própria. O **Perfil de credenciais SNMP padrão** dele é lido a cada sondagem de um dispositivo do site que não tem credenciais próprias. Defina os dois em um site e um dispositivo dali pode ser adicionado só com o endereço, recebendo ping e walk desde a primeira sondagem. O guia de sites diz até onde cada padrão desce pela árvore de sites.

## A substituição por monitor vinculado

Alguns equipamentos nenhuma sonda consegue alcançar ou consultar com ping de forma útil: um dispositivo atrás de um NAT, um appliance cuja saúde é melhor avaliada por uma verificação HTTP, um serviço cujo sinal real é uma verificação de porta. Para esses, **Editar configurações** na página **Configurações** do dispositivo tem um **Método de monitoramento**:

| Método | O que significa |
| --- | --- |
| **Sonda** | O padrão. Recebe ping da sonda atribuída no agendamento dela, e walk SNMP quando tem credenciais. |
| **Monitor vinculado** | O status de um monitor existente é o status deste dispositivo. |

Mudar um dispositivo para **Monitor vinculado** interrompe a sondagem dele. A sonda, o intervalo e o interruptor de sondagem saem do cartão **Polling & Data Collection**, os resultados de sondagem antigos do dispositivo são apagados, e o status dele vem do monitor que você vincular. Vincular um é opcional: até você fazer isso, o dispositivo aparece como **Pendente**, marcado com **Sem monitor**.

Voltar para **Sonda** restaura a sondagem e pede uma sonda. Um monitor que estava vinculado continua vinculado e continua alertando; ele só deixa de decidir o status do dispositivo.

A maioria dos dispositivos não precisa disso. Todo dispositivo consultado pela sonda já tem um status de acessibilidade, então não é preciso vincular um monitor Ping para ter um; vincule um monitor quando quiser os incidentes desse monitor.

## Sondagem e coleta de dados

A sondagem fica na página **Configurações** do dispositivo, no cartão **Polling & Data Collection** (**Editar: Consulta periódica**). Os padrões servem para um dispositivo novo, que não precisa de ajustes:

| Configuração | Descrição | Padrão |
| --- | --- | --- |
| Sonda | A sonda que consulta o dispositivo. | Definida quando o dispositivo é adicionado |
| Polling Enabled | A sonda consulta o dispositivo no agendamento abaixo. Desative para pausar a sondagem sem excluir o dispositivo. Enquanto está desativado, o dispositivo não tem status e o site dele o deixa de fora. | Ativado |
| Polling Interval (Minutes) | Com que frequência a sonda consulta o dispositivo. No mínimo 1 minuto. | 5 |
| Walk Interfaces | Faz o walk das tabelas de interfaces (IF-MIB) a cada sondagem: status, largura de banda, utilização e erros de cada porta, além dos vizinhos LLDP e CDP para o mapa. Enquanto está desativado, o dispositivo não tem contagem de interfaces. | Ativado |
| Collect Connected Endpoints | Também faz o walk das tabelas ARP e de encaminhamento da bridge para descobrir o que está conectado ao dispositivo: terminais de ponto de venda, impressoras, telefones, notebooks. A partir de uma tabela ARP, também preenche o endereço MAC dos dispositivos registrados nesses endereços. Custa walks extras a cada sondagem. | Desativado |
| OID Collection Template | Uma lista de OIDs compartilhada e com nome que o dispositivo coleta. Editar o modelo altera cada dispositivo vinculado na próxima sondagem dele. | Nenhum |
| Device-Specific Health OIDs | OIDs extras que só este dispositivo coleta, além dos do seu modelo. | Nenhum |
| Auto-Apply Vendor Health Template | Quando o fabricante do dispositivo é reconhecido e a lista de OIDs dele está vazia, preenche a lista com o modelo do fabricante na próxima sondagem. | Desativado; ativado para dispositivos que a descoberta importa |
| Device-Specific SNMP Tables | [Tabelas SNMP](#tabelas-snmp) extras das quais só este dispositivo faz walk, além das do seu modelo. Uma tabela com a mesma chave de uma tabela do modelo a substitui neste dispositivo. | Nenhuma |

Tudo de **Walk Interfaces** para baixo precisa de credenciais SNMP: em um dispositivo só com ping essas configurações são mantidas e não têm nenhum walk ao qual se aplicar.

Uma sonda consulta até `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivos ao mesmo tempo, 25 por padrão, e pede mais assim que tem espaço, então cada dispositivo é consultado no seu intervalo, por maior que seja a frota. A próxima consulta de um dispositivo é contada a partir de meio minuto antes da anterior, então ele está pendente quando a sonda pede esses minutos depois, em qualquer momento do minuto em que ela peça. Quando há mais dispositivos pendentes do que a sonda consegue consultar, o **Status** dela mostra **Atrasado** e a página dela mostra **Consultas de dispositivos de rede**: [Uma sonda está atrasada](/docs/probe/custom-probe#uma-sonda-está-atrasada) diz o que a ajuda a se recuperar. A sonda consulta primeiro os dispositivos que esperam há mais tempo, e um dispositivo que espera a sua vez não é dado como offline: os monitores dele mantêm o status até a sondagem dele chegar (veja [Um dispositivo de cada vez](#um-dispositivo-de-cada-vez)).

### Walk das interfaces

Com **Walk Interfaces** ativado e credenciais encontradas, cada sondagem acompanha, em cada interface, o status operacional e administrativo, os bits de entrada e saída, a utilização e os erros. O mesmo walk coleta os vizinhos LLDP e CDP para o mapa. Os vizinhos, e o modelo, o número de série e o firmware lidos da ENTITY-MIB, só mudam quando alguém move um cabo ou troca o hardware, então a sonda os lê na primeira sondagem de um dispositivo, depois uma vez por hora, e de novo na primeira sondagem depois que o dispositivo reinicia ou responde com outro nome do sistema, outra descrição ou outro `sysObjectID`; as sondagens intermediárias mantêm o que ela leu por último. Um dispositivo com **Collect Connected Endpoints** ativado lê seus vizinhos em toda sondagem.

Silencie uma interface na página **Interfaces** do dispositivo, para uma porta de laboratório ou um enlace desconectado de propósito, e ela continua no inventário, mas sai dos alertas e das métricas. Um walk com falha nunca apaga pela metade o que foi coletado: o último instantâneo das interfaces permanece, e o dispositivo é marcado com **SNMP failing** para que ninguém o tome por um atual.

### Modelos de saúde dos fabricantes

No editor **Health OIDs**, **Vendor Health Template** aplica um conjunto pronto de OIDs para o fabricante do dispositivo. Muitos modelos também trazem [tabelas SNMP](#tabelas-snmp), adicionadas com **Add a Vendor's Tables** no editor **Tabelas SNMP**.

| Modelo do fabricante | OIDs de saúde | Tabelas SNMP |
| --- | --- | --- |
| Generic (Host Resources MIB) | Carga da CPU, RAM total e disponível, carga média | Núcleos da CPU (uma linha por núcleo, seja qual for a numeração da plataforma) |
| Arista EOS | Carga da CPU, carga média, RAM total e disponível | — |
| Brocade Fabric OS (SAN switches) | Estado do switch, versão do firmware, CPU, memória | Status do switch, sensores (temperatura, ventiladores, fontes de alimentação), unidades substituíveis (FRUs) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatura, tensão de alimentação | Ventoinhas, portas PoE, fonte de alimentação redundante |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, memória livre, clientes Wi-Fi, conexão com o cnMaestro | Rádios Wi-Fi (banda, canal, largura, potência de transmissão, clientes, ruído de fundo, airtime, estado), SSIDs |
| Cisco IOS / IOS-XE | CPU, memória usada e livre, temperatura, estado das ventoinhas, estado das fontes | — |
| Cisco MDS 9000 (SAN switches) | CPU, memória | Fontes de alimentação, módulos, bandejas de ventiladores, VSANs |
| Dell Force10 / OS9 | CPU, memória | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatura, alarme de superaquecimento, estado da alimentação | Fontes de alimentação, ventoinhas, memória por slot, membros da pilha |
| Extreme Networks Fabric Engine / VOSS | Sessão vIST, contagem de I-SIDs | Adjacências do fabric (IS-IS) nomeadas pelo vizinho, CPU e memória por slot, sensores de temperatura, ventoinhas, fontes de alimentação |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, memória, clientes Wi-Fi, temperatura | Rádios Wi-Fi (canal, potência de transmissão, ruído de fundo), SSIDs |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Access points, access points ativos, clientes Wi-Fi | Access points (estado, clientes, endereço, software), rádios Wi-Fi (banda, canal, largura, ruído de fundo, airtime ocupado), WLANs (SSID, clientes) |
| Fortinet FortiGate | CPU, memória, disco | — |
| HPE / Aruba ProCurve | CPU, memória total e livre | — |
| HPE Aruba Instant (AOS 8) | Nome do cluster, versão do firmware, conductor | Access points (status, modelo, CPU, memória), rádios Wi-Fi nomeados pelo access point (canal, potência de transmissão, ruído de fundo, utilização, clientes, estado), SSIDs (clientes) |
| HPE Aruba Mobility Controller (AOS 8) | Access points, clientes Wi-Fi, função do controlador | Access points (status, modelo, grupo de AP), rádios Wi-Fi nomeados pelo access point (banda, canal, potência de transmissão, utilização, clientes, modo), SSIDs (clientes, access points ativos e fora do ar), processadores, memória |
| Huawei VRP | CPU, memória, temperatura | — |
| Juniper Junos | CPU, buffer de memória, temperatura | — |
| MikroTik RouterOS | Carga da CPU, temperatura, tensão | — |
| Palo Alto PAN-OS | CPU de gerenciamento, utilização de sessões, sessões ativas | — |
| Sophos Firewall (SFOS / XGS) | Memória, disco, swap, estado de HA e estado do par, serviço IPsec, temperatura da CPU (SFOS v22 e posteriores) | Túneis IPsec (o status exige SFOS v20 e posteriores), núcleos da CPU |
| TP-Link Omada Access Points (EAP) | Clientes Wi-Fi | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | Carga da CPU, RAM total e disponível | — |
| Ubiquiti UniFi Access Points | Estado isolado, carga média, RAM total e disponível | Rádios Wi-Fi (banda, airtime), SSIDs (banda, canal, clientes, potência de transmissão, qualidade da conexão), núcleos da CPU |

Os OIDs do modelo são copiados para a lista própria do dispositivo, onde você pode podá-los ou ampliá-los. Depois que o primeiro walk identifica o fabricante, a visão geral do dispositivo oferece o modelo correspondente enquanto ele acrescentar algo, e **Adicionar verificações de saúde** o adiciona com um clique. A correspondência lê o `sysObjectID` do dispositivo, e o `sysDescr` dele quando um mesmo número enterprise abriga dois sistemas operacionais: o Extreme Fabric Engine em hardware universal informa o mesmo enterprise (1916) que o EXOS, e só a descrição dele (`…-FabricEngine (9.0.4.0)`) os diferencia. Os access points UniFi são diferenciados dos roteadores da Ubiquiti da mesma forma (`U6-Pro 6.6.50.15098`), também quando um firmware mais antigo responde com o ramo do Net-SNMP, e os access points IQ Engine dos switches Aerohive que compartilham o ramo deles (`AP230, HiveOS 8.2r1`).

Os dispositivos com **Auto-Apply Vendor Health Template** ativado recebem os OIDs e as tabelas do modelo na primeira sondagem: os dispositivos que uma regra de importação automática traz, e os importados de **Revisar resultados** com o interruptor do modelo do fabricante ativado, como ele fica a menos que você o desative. Para dar a muitos dispositivos o modelo deles de uma vez, como uma frota descoberta antes de o interruptor existir, selecione-os na lista **Dispositivos** e use **Aplicar modelo do fabricante** (veja [Alterar muitos dispositivos de uma vez](#alterar-muitos-dispositivos-de-uma-vez)).

Aplicar um modelo do fabricante é uma cópia única, então nada se propaga quando o modelo muda. Para qualquer coisa além de um único dispositivo, use um **OID Collection Template**; os modelos dos fabricantes são oferecidos como ponto de partida quando você cria um.

### Modelos de coleta de OID

Um **OID Collection Template** (**Rede → Configurações → Modelos de coleta de OID**) é uma lista de OIDs com nome, normalmente o de um tipo de dispositivo como "Cisco Catalyst 9300", à qual quantos dispositivos você quiser se vinculam. O vínculo é vivo, não uma cópia: a lista de OIDs de um dispositivo é montada a cada sondagem, então editar um modelo muda o que cada dispositivo vinculado coleta na próxima sondagem, sem nenhuma etapa de sincronização.

Antes de criar um, confirme que você precisa dele. Os bits de entrada e saída por porta, o status operacional, a utilização e os erros por segundo são coletados de cada porta a cada sondagem sem OID nenhum (veja [Walk das interfaces](#walk-das-interfaces)), e já podem gerar alertas por porta. Os modelos servem para o que não é por porta: CPU, memória, temperatura, ventoinhas, fontes de alimentação, pares BGP.

Vindo do Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | Um OID desse modelo |
| Regra de descoberta "Network interfaces by SNMP" com protótipos de item | Embutido e sempre ativo para os contadores de interface: nada a escrever |
| Trigger | Critérios do monitor |
| Protótipo de trigger, um por interface descoberta | Um critério com **Interface** definido como `*`, que se desdobra por porta |
| Regra de descoberta sobre qualquer outra tabela SNMP (túneis, rádios, ventoinhas) com protótipos de item | Uma [tabela SNMP](#tabelas-snmp) no modelo |
| Protótipo de trigger sobre uma tabela assim | Um critério SNMP Table Value ou SNMP Table Row Is Unhealthy com **Row** definido como `*` |
| Grupo de hosts | Rótulos |
| Ação "Link template on host discovery" | O **OID Collection Template** de uma regra de importação automática |
| Ação sobre um grupo de hosts ("alertar em cada switch") | Uma [política de alertas](#políticas-de-alertas) |

Um OID em um modelo é coletado como está escrito, então um OID que aponta para uma linha de uma tabela (`…ifSpeed.3`) coleta só essa linha, seja o que for que estiver no índice 3 no dia da sondagem. Tudo o que é uma lista — túneis, rádios, ventoinhas, vizinhos — pertence a uma [tabela SNMP](#tabelas-snmp), que faz o walk de cada linha e acompanha as linhas conforme elas aparecem e somem. Os dados de interface por porta não precisam de nenhum dos dois: o walk das interfaces registra como séries o status operacional, os bits de entrada e saída por segundo, a utilização e uma taxa combinada de erros por segundo. Os erros por direção, os descartes, o status administrativo e a velocidade do enlace vão para o inventário de interfaces do dispositivo, mas não são séries e não podem gerar alertas.

Há três formas de vincular dispositivos, e em uma frota que a descoberta continua encontrando, a terceira é a que mais importa:

- Um dispositivo de cada vez, no cartão **Polling & Data Collection** do dispositivo.
- Em massa, selecionando dispositivos na lista **Dispositivos** e usando **Set OID Collection Template**. A coluna **Modelo** da lista mostra quais dispositivos estão vinculados a quê.
- Automaticamente, definindo um OID Collection Template em uma regra de importação automática, para que cada dispositivo importado por uma varredura seja vinculado no momento em que é criado.

Um dispositivo coleta primeiro os OIDs do seu modelo e depois os seus próprios **Device-Specific Health OIDs**. Quando os dois apontam para o mesmo OID, ele é coletado uma vez, prevalecem o nome e a descrição do dispositivo, e as entradas do modelo mantêm o seu lugar, então os acréscimos específicos do dispositivo nunca conseguem empurrá-las para fora.

| Limite | Valor |
| --- | --- |
| OIDs de saúde que um dispositivo consulta | 200 |
| OIDs em um modelo | 150 |
| OIDs próprios de um dispositivo vinculado | 50 |
| OIDs próprios de um dispositivo não vinculado | 200 |

Os limites se somam, então um dispositivo vinculado nunca pode consultar mais de 200 OIDs. Ultrapassá-los é um erro de validação ao salvar, nunca um corte silencioso na sondagem, e vincular um dispositivo que já tem mais de 50 OIDs próprios é recusado com uma mensagem que diz quantos remover.

Um modelo ao qual ainda há dispositivos vinculados não pode ser excluído. Desvincule-os antes, por exemplo com a ação em massa **Clear OID Collection Template**, para que uma exclusão nunca interrompa em silêncio a coleta de uma frota inteira.

### OIDs personalizados

Adicione os OIDs que você quiser coletar a cada sondagem, em um modelo ou como acréscimos específicos do dispositivo:

| Campo | Descrição | Obrigatório |
| --- | --- | --- |
| OID | O OID numérico, como 1.3.6.1.2.1.1.1.0. | Sim |
| Nome | Um nome amigável para o OID, como sysDescr. | Não |
| Descrição | O que o OID representa. | Não |

Os valores coletados aparecem em gráficos na página **Métricas** do dispositivo, e os critérios **Valor do OID SNMP**, **OID SNMP presente** e **Taxa do OID SNMP (por segundo)** alertam sobre eles. Um contador (Counter32 ou Counter64) só cresce, então alerte sobre a rapidez com que ele cresceu desde a sondagem anterior. O seletor de OIDs desses critérios lista os OIDs que o dispositivo escolhido coleta, os do modelo e os dele, então não há nada para digitar.

Listas longas de OIDs são divididas em várias requisições SNMP GET para que cada uma caiba em um único datagrama UDP. Se você mantinha suas listas de OIDs curtas porque uma versão anterior informava como offline um dispositivo que respondia `tooBig`, não precisa mais.

### Encontrar OIDs com um walk SNMP

A página **Walk SNMP** de um dispositivo, em **Mais** no menu dele, lista cada OID que o dispositivo responde, com tipo, valor e, quando o OneUptime conhece a MIB, nome. É o `snmpwalk` que você executaria a partir da rede da sonda, executado pela própria sonda do dispositivo com as credenciais que o OneUptime guarda para ele, que nunca chegam ao seu navegador.

Digite um OID numérico em **OID inicial** ou clique em um dos pontos de partida logo abaixo: **Tudo**, **Sistema**, **Interfaces**, **Recursos do host** ou **Específico do fabricante**. Depois clique em **Fazer walk**. A sonda pega o walk em até dez segundos e faz uma solicitação por vez, no máximo 1.000 OIDs em no máximo 45 segundos, então um walk nunca sobrecarrega o dispositivo. Quando há mais para ler, **Continuar o walk** lê os próximos 1.000 a partir de onde ele parou. Cada dispositivo tem um walk em andamento por vez, e os walks dele são mantidos por dois dias.

Cada linha diz onde o OID dela é conhecido: um valor que um modelo de saúde de um fabricante coleta, uma coluna da tabela SNMP de um modelo de fabricante, um contador que o walk das interfaces já exibe em gráfico para cada porta, ou um OID sob a MIB do fabricante. A partir de uma linha:

- **Coletar** adiciona o OID aos **Device-Specific Health OIDs** do dispositivo: cada sondagem o coleta a partir da próxima, e a página **Métricas** do dispositivo o exibe em gráfico. Em um dispositivo vinculado a um OID Collection Template, o menu da linha pode adicioná-lo ao modelo em vez disso, para cada dispositivo que o usa.
- **Criar alerta**, que aparece quando o OID passa a ser coletado, abre um novo monitor de dispositivo de rede para o dispositivo com um critério no OID. Um contador começa em **Taxa do OID SNMP (por segundo)** e um medidor em **Valor do OID SNMP**, ambos acima de um limite que você define; um tempo de atividade alerta abaixo de dez minutos (o dispositivo reiniciou), qualquer outro valor quando muda em relação ao lido.
- **Copiar OID**, no menu da linha, copia o OID.

**Baixar**, ao lado do resumo do walk, salva o que o walk leu em um arquivo: **Texto do snmpwalk (.txt)**, um OID por linha como o `snmpwalk -On` imprime, que qualquer ferramenta SNMP e o suporte de qualquer fabricante leem, ou **Planilha CSV (.csv)**, com o nome, a MIB, o tipo e o valor de cada OID. O arquivo traz cada OID que o walk leu, incluindo os walks continuados, seja o que for que o filtro mostre, e recebe o nome do dispositivo, da subárvore e do horário em que foi salvo. Quem pode ler o último walk do dispositivo pode baixá-lo.

Um walk que falha diz por quê, e o que verificar: um dispositivo que não responde (SNMP desligado, UDP 161 bloqueada ou, em v1 e v2c, uma community string errada, que um agente ignora sem dizer nada), um usuário, senha ou protocolo SNMPv3 que o dispositivo recusou, ou uma parte da árvore que a visão SNMP das credenciais deixa de fora. Um walk que para no meio do caminho mantém o que leu. Fazer walk exige a permissão **Create Network Device Diagnostic** e uma sonda recente o bastante para fazer walks SNMP: com uma mais antiga, a página pede que você a atualize.

### Walk de muitos dispositivos de uma vez

Quando um valor importa em toda a frota, como a CPU de cada roteador ou a temperatura de cada switch de um site, faça o walk dos dispositivos juntos em vez de uma página de dispositivo por vez. Selecione-os na lista **Dispositivos**, marcando linhas ou selecionando todos os dispositivos que os filtros encontram, e use **Walk SNMP** em **Ações em massa**. Ou clique em **Comparar com outros dispositivos** no menu de um OID na própria página **Walk SNMP** de um dispositivo: a página abre com esse dispositivo escolhido e esse OID como ponto de partida, e você adiciona os demais. A página também fica em **Rede → Avançado → Walk SNMP**, onde você escolhe os dispositivos um a um ou todos os dispositivos com um rótulo.

Cada dispositivo passa por walk como na própria página dele: pela própria sonda, com as credenciais SNMP que o OneUptime guarda para ele (v1, v2c ou v3, do dispositivo, do perfil de credenciais dele ou do site dele), no máximo 1.000 OIDs por dispositivo. O walk é feito em até 50 dispositivos por vez. Comece por um OID para verificar esse valor em cada dispositivo, ou por uma subárvore para comparar o que os dispositivos expõem sob ela. A resposta de cada dispositivo aparece assim que chega, e a página espera até cinco minutos pela sonda mais lenta.

Os resultados listam cada OID que algum dispositivo respondeu, um OID por linha:

- **Respondido por** diz quantos dos dispositivos cujo walk chegou ao OID o respondem, e se expande para mostrar o valor de cada dispositivo. Um dispositivo cujo walk parou no limite antes do OID nunca é contado como um dispositivo sem ele.
- Um valor que todos os dispositivos leem igual aparece uma vez; números que diferem aparecem como o menor e o maior, e textos que diferem, como a quantidade de valores diferentes.
- **Apenas OIDs que alguns dispositivos não respondem**, ao lado do filtro, deixa só os OIDs que parte da frota não tem.
- **Coletar em 12 dispositivos** adiciona o OID a cada dispositivo que o responde e ainda não o coleta, como **Coletar** faz em um só dispositivo: uma vez por dispositivo, nunca duas, e um dispositivo que recusa, porque a lista dele está cheia, por exemplo, é citado com o motivo enquanto os outros seguem adiante. Quando esses dispositivos estão vinculados a um OID Collection Template, o menu da linha pode adicionar o OID ao modelo em vez disso, para cada dispositivo que o usa.

Acima dos resultados, cada dispositivo cujo walk não foi completo aparece com o motivo e o que corrigir: sem sonda, sem credenciais SNMP, credenciais recusadas, sem resposta ou sem relatório da sonda. O nome de um dispositivo abre a página **Walk SNMP** do próprio dispositivo já neste walk, onde **Continuar o walk** lê mais adiante e **Criar alerta** abre um novo monitor. **Baixar CSV** salva cada OID de cada dispositivo em um só arquivo, com o nome do dispositivo na primeira coluna. O endereço da página guarda os dispositivos e o OID, então recarregar a página ou abrir um link compartilhado abre o mesmo walk, e os walks são mantidos por dois dias.

### Tabelas SNMP

Parte do que um dispositivo sabe é uma lista: uma linha por túnel IPsec, rádio Wi-Fi, SSID, vizinho do fabric, ventoinha ou fonte de alimentação. Uma tabela SNMP é definida pelas suas colunas, e cada linha passa por walk a cada sondagem, então um túnel adicionado, renomeado ou excluído é acompanhado sem que ninguém edite nada.

| Campo | O que faz |
| --- | --- |
| Nome e chave | Como a tabela se chama. A chave (letras, dígitos e sublinhados, gerada a partir do nome quando deixada em branco) é o que critérios, métricas e variáveis de modelo usam, então renomear uma tabela nunca quebra um alerta. |
| Tipo | O que são as linhas: túneis VPN, access points Wi-Fi, rádios Wi-Fi, SSIDs Wi-Fi, vizinhos de roteamento, hardware ou genérico. Os tipos Wi-Fi alimentam a [página Wi-Fi](#a-aba-wi-fi) do dispositivo. |
| Colunas | Os OIDs de coluna a coletar (o OID da entrada da tabela mais o número da coluna, como `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` para o status de um túnel Sophos), cada um com um nome e, opcionalmente, uma unidade, uma função (status, banda, canal, largura do canal, potência de transmissão, clientes, ruído de fundo, utilização, SSID), rótulos de valores e valores saudáveis. |
| Nomes das linhas | Colunas opcionais cujos valores dão nome a cada linha, como o nome da conexão de um túnel. Sem elas, as linhas recebem o nome do seu índice. Um nome pode vir de uma tabela irmã que compartilha o índice (o Fabric Engine nomeia as adjacências IS-IS a partir de `rcIsisAdjHostName`), ou de uma tabela mãe cujo índice começa o desta tabela (o Aruba Instant nomeia cada rádio pelo seu access point). Uma tabela indexada por um nome (o ArubaOS indexa os seus SSIDs pelo SSID) recebe o nome do seu índice decodificado. |
| Limite de linhas | Quantas linhas manter: 100 por padrão, 250 no máximo. |

Números são lidos como números, e um texto que começa com um número é lido como esse número (`"36"`, `"-95 dBm"`, `"80MHz"`), porque muitos fabricantes colocam números dentro de strings. Defina o tipo de valor de uma coluna como **Text only** para valores que só parecem numéricos. Os **Value labels** transformam códigos em palavras (`0=inactive, 1=active`): o valor bruto continua sendo o que vai para os gráficos e as comparações, o rótulo é o que é exibido. Os **Healthy values** (`1`) dizem quais valores significam que está tudo bem: eles colorem a linha na página **Tabelas SNMP** do dispositivo e alimentam o critério **Linha da tabela SNMP não íntegra**.

Algumas colunas dos modelos dos fabricantes também **ajustam** o número que leem, para MIBs que guardam um valor em uma unidade própria: o ArubaOS informa a potência de transmissão dobrada (lida × 0.5), o Aruba Instant o ruído de fundo sem o sinal (× −1), o Aerohive o ruído de fundo mais 256 (− 256), e o controlador da Extreme a largura do canal em passos de 20 MHz (× 20). O número ajustado é o que é exibido, colocado em gráficos e comparado, então **Noise Floor Maior que -80** significa o mesmo em todos os fabricantes, e o editor de tabelas mostra a conta embaixo da coluna.

As tabelas vêm de um [OID Collection Template](#modelos-de-coleta-de-oid), compartilhado por cada dispositivo vinculado (até 10 tabelas), ou do próprio dispositivo em **Device-Specific SNMP Tables** (até mais 10). Elas são mescladas por chave a cada sondagem, o modelo primeiro, e uma tabela do dispositivo com a mesma chave substitui a do modelo. Os dois editores oferecem **Add a Vendor's Tables**.

A sonda faz o walk de cada coluna como uma subárvore, dentro de um orçamento de 30 segundos compartilhado por todas as tabelas do dispositivo. Uma tabela cujo walk não é possível diz por quê e nunca faz a sondagem falhar: a página **Tabelas SNMP** do dispositivo mantém as últimas linhas válidas e informa que o walk mais recente falhou, enquanto os critérios julgam só o que este walk produziu, então um timeout nunca é lido como uma tabela vazia. Cada célula numérica é registrada como a métrica `oneuptime.monitor.snmp.table.value`, com os atributos `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` e `snmpTableRowIndex`, então um painel pode mostrar o status de cada túnel ou a potência de transmissão de cada rádio, e um monitor de métricas pode agrupar por `snmpTableRow`.

### A aba Wi-Fi

Um dispositivo cujo walk inclui uma tabela Wi-Fi — access points, rádios ou SSIDs, como os modelos Wi-Fi dos fabricantes os trazem — ganha uma página **Wi-Fi**. Ela abre com os access points ativos (em um controlador), os rádios ligados, os clientes e os SSIDs, e depois lista cada access point que um controlador gerencia com o seu estado, rádios e clientes; cada rádio com banda, canal, frequência, largura do canal, potência de transmissão, clientes, ruído de fundo e airtime; e cada SSID com a sua banda e os seus clientes. As colunas são encontradas pela função delas, então as tabelas de qualquer fabricante que marquem as próprias colunas aparecem da mesma forma.

Os fabricantes dividem essas informações de formas diferentes, e a página as junta de novo:

- A frequência é calculada a partir da banda e do canal com o plano de canais 802.11 (2.4, 5 e 6 GHz). Um controlador que informa a frequência onde a MIB dele diz canal (o da Extreme) é lido ao contrário.
- Um rádio que não informa a banda é posicionado pelo canal: de 1 a 14 é 2.4 GHz, de 32 a 177 é 5 GHz, e um número que só o 6 GHz usa (37, 53, 181…) é 6 GHz.
- O UniFi informa canal, potência de transmissão e clientes por SSID: um rádio os obtém dos SSIDs da sua banda.
- A Aruba conta os clientes por rádio: os clientes de um access point são os dos seus rádios.
- Uma interface que não transmite nenhuma rede (o IQ Engine lista todas as interfaces, com N/A nessas) não é listada como SSID.
- Uma rede que um access point mantém para si mesmo não é um SSID, então não é listada nem contada: o link mesh sem fio do UniFi (`vwire-…`) e a rede dele para adotar novos dispositivos UniFi (`element-…`), e os serviços WDS e mesh de um controlador Extreme. Um SSID oculto que você mesmo criou é listado como qualquer outro.

Em um dispositivo que ainda não informa Wi-Fi, a página indica o modelo do fabricante dele, encontrado a partir da última sondagem da mesma forma que a aplicação automática, e o aplica com **Aplicar modelo**; os rádios aparecem depois da próxima sondagem.

### Fabricantes de Wi-Fi compatíveis

O que cada fabricante de Wi-Fi informa via SNMP, e o que só a nuvem dele tem:

| Fabricante | Access points e controladores | Modelo do fabricante | Lido via SNMP | Exige a API em nuvem do fabricante (não desenvolvida) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Access points Wi-Fi corporativos (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Banda, canal, largura, potência de transmissão, clientes, ruído de fundo, airtime e estado de cada rádio; SSIDs; CPU, memória | Visões da frota no cnMaestro |
| Ubiquiti UniFi | Access points UniFi (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Banda e airtime de cada rádio; canal, clientes e potência de transmissão de cada SSID; CPU por núcleo, memória | Dados por cliente e visões por site no aplicativo UniFi Network |
| HPE Aruba | Clusters Instant (AOS 8), por meio do controlador virtual | HPE Aruba Instant (AOS 8) | Status, CPU e memória de cada access point; canal, potência de transmissão, ruído de fundo, utilização, clientes e estado de cada rádio; SSIDs com clientes | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Status de cada access point gerenciado; banda, canal, potência de transmissão, utilização e clientes de cada rádio; SSIDs com clientes; CPU e memória do controlador | — |
| HPE Aruba | Access points com AOS 10, gerenciados pelo Aruba Central | — | Acessibilidade (ping) | Rádios, SSIDs e clientes: a API do Aruba Central |
| Extreme Networks | Access points IQ Engine (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Canal, potência de transmissão e ruído de fundo de cada rádio; SSIDs; CPU, memória, clientes, temperatura | Visões de clientes e da frota no ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (antigo Extreme Campus Controller) e controladores ExtremeWireless | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Estado e clientes de cada access point; banda, canal, largura, ruído de fundo e airtime ocupado de cada rádio; WLANs com clientes | — |
| TP-Link | Access points Omada (EAP) | TP-Link Omada Access Points (EAP) | A contagem de clientes, em firmware com a MIB de clientes EAP da TP-Link | Rádios, canais e SSIDs: a API do Omada Controller |
| Juniper | Access points Mist | — | Acessibilidade (ping); access points que ficam ativos e fora do ar, pelos webhooks do Mist | Todo o resto: a API em nuvem do Mist |

Os modelos são correspondidos a partir do `sysObjectID` e do `sysDescr` de cada dispositivo, então a aplicação automática, o **De acordo com o fabricante de cada dispositivo** da ação em massa **Aplicar modelo do fabricante** e a página Wi-Fi os escolhem sem que você precise dizer, exceto o da TP-Link, que você mesmo aplica. Para ativar o SNMP, por fabricante:

- **Cambium**: no cnMaestro, o SNMP é definido por grupo de AP (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), com uma community v2c ou um usuário v3. Adicione cada access point.
- **Ubiquiti UniFi**: ative o SNMP no aplicativo UniFi Network, que o configura nos dispositivos que gerencia. Adicione cada access point.
- **HPE Aruba Instant**: ative o SNMP para o cluster e adicione o endereço do controlador virtual dele como um único dispositivo; ele responde por cada access point.
- **HPE Aruba Mobility Controller**: adicione o controlador; os access points de campus não respondem a SNMP por conta própria.
- **Extreme IQ Engine**: ative o SNMP na política de rede que o ExtremeCloud IQ envia aos access points, e adicione cada access point.
- **Extreme Wireless Controller**: ative o SNMP nas configurações de administração do controlador e adicione o controlador.
- **TP-Link Omada**: ative o SNMP para o site no Omada Controller (Network Config → SNMP), adicione os access points e aplique o modelo pela página de Configurações deles ou com **Aplicar modelo do fabricante**.
- **Juniper Mist**: os access points Mist não respondem a SNMP. Adicione-os como dispositivos só com ping para a acessibilidade, e envie o webhook `device-updowns` do Mist para um [monitor de requisições recebidas](/docs/monitor/incoming-request-monitor) para transformar em incidente um access point que fica offline.

A tabela de um controlador mantém até 250 linhas: em um controlador com mais de 250 access points ou rádios, o restante não é listado, e a tabela avisa. As contagens de access points e de clientes dele são OIDs de saúde, então contam tudo.

### Transceptores

Os ópticos SFP, SFP+, SFP28 e QSFP nas portas de um dispositivo são lidos a cada sondagem que faz o walk das interfaces: não há nada para ativar nem modelo para aplicar. Para cada óptico, o OneUptime guarda:

- O que ele é: fabricante, número da peça, número de série, revisão, tipo e comprimento de onda, como o óptico os informa. Ópticos de terceiros (FS.com, FLEXOPTIX, Carritech e os demais) são lidos da mesma forma que os do fabricante do switch.
- As leituras dele: temperatura, tensão de alimentação, corrente de polarização do laser e potência transmitida e recebida, do monitoramento óptico digital (DOM, também chamado de DDM). Um QSFP informa potência e polarização por lane.
- Os limites do próprio dispositivo: os limites baixo e alto de aviso e de alarme que o switch informa para cada leitura. Um óptico é avaliado por esses e por nada mais; o OneUptime nunca inventa limites próprios.
- Um mês de potência recebida: a média diária da lane mais fraca nos últimos 30 dias. Um conector sujo, uma fibra dobrada ou um óptico se desgastando aparecem aqui semanas antes de o enlace cair.

A página **Interfaces** do dispositivo abre com um cartão **Transceptores**: primeiro os problemas, depois uma linha por óptico com a porta, o que ele é, um status em palavras e as leituras. Uma leitura além de um limite é colorida e nomeada (**Alarme baixo**, **Aviso alto**), e um pequeno gráfico da potência recebida do mês fica ao lado do valor RX; a linha de um QSFP mostra a pior lane dele. Clique em uma linha para ver cada lane contra cada limite, a tendência da potência recebida com o melhor dia e a identidade do óptico. Um dispositivo que não informa nenhum óptico, só com portas de cobre ou com um agente que não os expõe, não mostra o cartão.

| Status | Significa |
| --- | --- |
| Saudável | Toda leitura para a qual o dispositivo tem limites está dentro deles. |
| Aviso | Uma leitura está no limite de aviso ou além dele. |
| Alarme | Uma leitura está no limite de alarme ou além dele, ou o dispositivo sinaliza perda de sinal ou falha do transmissor. |
| Não detectado | A porta tinha um óptico e não informa mais nenhum, enquanto a porta continua habilitada. A página continua mostrando o que havia ali. |
| Sem limites | O óptico informa leituras, mas o dispositivo não informa limites para avaliá-las. Alerte sobre elas com **Leitura do transceptor SNMP**. |
| Detectado | O óptico não informa nenhum diagnóstico: comum em SFPs de cobre e cabos direct-attach. |
| Porta desabilitada | A porta está desligada, então o laser está apagado de propósito: as leituras aparecem, mas nunca são avaliadas. |

O `sysObjectID` do dispositivo escolhe de onde vêm as leituras: primeiro a tabela do próprio fabricante, quando ela traz o que a padrão não traz, e a ENTITY-SENSOR-MIB como alternativa.

| Dispositivos | Lido de | Limites |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, associada às portas pela ENTITY-MIB | Sim |
| Arista | ENTITY-SENSOR-MIB, com os limites da ARISTA-ENTITY-SENSOR-MIB | Sim |
| Juniper | JUNIPER-DOM-MIB, com leituras por lane para ópticos multi-lane | Sim |
| HPE Comware e H3C | HH3C-TRANSCEIVER-INFO-MIB | Sim |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Sim |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), com indicadores de perda de sinal e falha do transmissor | Não |
| Cambium Networks cnMatrix (4.5 e posteriores) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | Não |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), lido como texto: `-inf` significa ausência de luz | Não |
| Todos os outros dispositivos | ENTITY-SENSOR-MIB (RFC 3433), associada às portas pela ENTITY-MIB | Não |

A primeira sondagem lê tudo. As sondagens seguintes leem só o que muda — as leituras, e os números de série que denunciam um óptico trocado —, e o resto (limites, identidade, qual óptico está em qual porta) é lido de novo quando um óptico é inserido, removido ou trocado, e pelo menos uma vez por hora. Um dispositivo sem nenhuma dessas MIBs custa uma requisição por MIB testada. A leitura tem um orçamento próprio de 20 segundos, e uma leitura que expira ou é interrompida mantém os últimos ópticos válidos do dispositivo em vez de informá-los como sumidos.

Um óptico ausente de uma porta habilitada aparece na hora como **Não detectado** na página, e conta como ausente para os alertas depois de duas sondagens seguidas, então um agente que responde vazio uma vez não aciona ninguém. Um óptico retirado de uma porta desligada é simplesmente esquecido, e uma interface silenciada mantém o óptico na página, mas nunca gera alerta.

Cada leitura também é uma métrica do dispositivo, uma série por porta e lane, nas unidades que a página mostra: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` e `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), com os atributos `interfaceName`, `interfaceIndex` e `lane`. Um painel pode mostrar a luz de um enlace ao longo de meses, e um monitor de métricas pode alertar sobre ela.

Uma investigação do OneUptime AI sobre um incidente ou alerta de um monitor de dispositivo de rede começa pelos ópticos das portas envolvidas: se ainda são detectados ou não, cada leitura contra os limites do dispositivo e a potência recebida das últimas semanas. A IA também pode ler os ópticos de qualquer dispositivo quando você pergunta sobre eles.

### Identidade do dispositivo

Depois do primeiro walk bem-sucedido, o OneUptime lê o grupo de sistema SNMPv2 e, quando o dispositivo oferece suporte, a ENTITY-MIB, e preenche o registro do dispositivo: nome do sistema, descrição, localização, contato, tempo ativo, fabricante, modelo, número de série e versão do firmware. Nos dispositivos FortiGate, Juniper, MikroTik e Sophos, mais uma requisição lê da MIB própria do fabricante o que a ENTITY-MIB deixa vazio. O OID enterprise do fabricante (`sysObjectID`) é a impressão digital do dispositivo: ele indica o fabricante e escolhe o modelo do fabricante correspondente. As mesmas informações aparecem no [inventário](/docs/inventory/cmdb-sync#atributos-de-ativo-dos-dispositivos-de-rede) junto com todos os seus outros ativos.

Um dispositivo só com ping mantém o nome e o endereço que você, ou uma varredura de descoberta, deu a ele. O que a sua própria consulta não leu, ele obtém da descoberta:

- O nome do sistema, a descrição, o `sysObjectID`, a localização, o contato, o modelo, o número de série, o firmware e a versão do software que a última [varredura de descoberta](#descobrir-dispositivos-com-uma-varredura-de-rede) do seu endereço leu por SNMP, e os nomes DNS reverso e NetBIOS que ela encontrou.
- O endereço MAC, da tabela ARP de um roteador percorrido do seu site ou, senão, da primeira porta Ethernet que essa varredura leu.
- Para um dispositivo consultado por um nome DNS, o endereço para o qual a sonda resolveu esse nome.

Esses valores ficam ao lado dos campos do próprio dispositivo, nunca gravados neles, e cada varredura, walk de roteador ou consulta que lê um deles de novo o atualiza. Uma varredura lê o endereço MAC, o modelo, o número de série, o firmware e a versão do software de um host com mais algumas solicitações depois do grupo de sistema, por no máximo cinco segundos por host. Um host que deixa de responder a elas continua contando como um host que respondeu, e o que a varredura não conseguiu ler mantém o último valor. A visão geral do dispositivo e o seu item no inventário mostram qual varredura, roteador ou sonda leu cada valor, e quando. Um valor que você salvou no dispositivo nunca é substituído. Quando uma varredura encontra outra máquina no endereço do dispositivo, como uma concessão DHCP que mudou, a visão geral avisa, e nada do que essa varredura leu ali é usado. A coluna **Vendor / Model** da lista **Dispositivos** mostra o fabricante que os valores do dispositivo indicam, e o filtro **Fornecedor** da lista e a ordenação da coluna encontram cada dispositivo pelo fabricante que a coluna mostra, seja ele salvo no dispositivo, lido pela sua consulta ou por uma varredura, ou indicado pelo seu controlador de rede ou pela lista de dispositivos descobertos.

Um switch, ponto de acesso ou appliance Meraki não informa por SNMP número de série nem firmware: consultado diretamente, responde ao grupo de sistema e às tabelas de interfaces, que dão o modelo e o endereço MAC dele, e nada mais. Quando uma [conexão do Meraki](/docs/monitor/network-traffic#cisco-meraki-sem-netflow) lê a organização dele, o dispositivo obtém esses dados, e tudo o mais que a sua consulta deixa vazio, do painel do Meraki, e o cartão **Inventário** dele nomeia a conexão em uma linha **Meraki**.

Para ler um dispositivo de novo agora, clique em **Atualizar** no cartão **Inventário** dele. A sonda o consulta em até um minuto, e a conexão do Meraki lê a organização de novo. O cartão diz quando a nova leitura chegou, ou que a sonda não conseguiu alcançar o dispositivo. **Atualizar** aparece para quem pode editar dispositivos de rede, em um dispositivo que uma sonda consulta ou que uma conexão do Meraki descreve. Quando a nova leitura chega, o estado do dispositivo e o cartão **Detalhes do dispositivo** dele também a mostram. Se três minutos depois só o painel do Meraki ainda não foi lido, o cartão diz isso, com um link para a conexão do Meraki na página **Tráfego** da rede, cuja linha diz por quê.

## Descobrir dispositivos com uma varredura de rede

Em vez de adicionar os dispositivos um de cada vez, varra uma faixa de endereços a partir de uma sonda e importe o que responder.

```mermaid title="De uma varredura a dispositivos consultados"
flowchart TB
    Scan["Varredura de descoberta<br/>em uma sonda"]
    Ping["Ping em cada endereço<br/>da faixa"]
    Check{"Método de varredura?"}
    Read["Ler via SNMP o nome e o<br/>fabricante de cada host"]
    Found["Hosts encontrados"]
    Review["Review Results:<br/>escolher e importar"]
    Rules["Regras de importação<br/>automática: importam sozinhas"]
    Devices["Dispositivos, consultados<br/>pela sonda da varredura"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Abrir a Descoberta
Acesse **Rede → Descoberta** e clique em **Iniciar varredura**. **Discover Devices** na **Visão geral** da Rede abre o mesmo formulário.

### Dizer o que varrer
Digite a faixa em **Alvo da varredura**, confira a **Sonda** e escolha o **Método de varredura**: **ICMP (ping)**, com o qual uma varredura nova começa, ou **SNMP**.

### Adicionar as credenciais a testar
Só uma varredura SNMP pede credenciais: escolher **SNMP** acrescenta a etapa **Credenciais SNMP**, com os conjuntos de credenciais a testar. Uma [varredura ICMP](#varreduras-icmp) não tem segunda etapa, e **Iniciar varredura** fica na primeira página.

### Iniciar a varredura
Clique em **Iniciar varredura**. A sonda varre a faixa e informa quantos hosts varreu e quantos responderam: quantos responderam ao SNMP ou, em uma varredura ICMP, quantos responderam ao ping. Para varrer a faixa de novo mais tarde, clique em **Executar novamente** na varredura.

### Importar o que ela encontrou
Clique em **Revisar resultados** na varredura, escolha os hosts a importar e clique em **Próximo**. Escolha com que frequência eles são verificados e se cada um recebe um monitor, e então importe-os; veja [Importar o que uma varredura encontrou](#importar-o-que-uma-varredura-encontrou).
:::

| Campo | Descrição | Obrigatório |
| --- | --- | --- |
| Alvo da varredura | Os endereços a varrer, em [notação CIDR ou de faixas de octetos](#notação-do-alvo-da-varredura). | Sim |
| Sonda | A sonda que executa a varredura. Ela precisa alcançar a faixa diretamente. No OneUptime Cloud, precisa ser uma sonda própria: as sondas da OneUptime na internet não executam varreduras. Um projeto com exatamente uma sonda personalizada começa com ela. Um projeto sem sonda própria é avisado disso, com **Adicionar uma sonda** ao lado do campo. | Sim |
| Método de varredura | **ICMP (ping)** envia ping a cada endereço da faixa e lista o que responde, sem credenciais: uma [varredura ICMP](#varreduras-icmp). **SNMP** também envia ping e depois pergunta a cada host que responde o nome e o fabricante. Uma varredura nova começa em **ICMP (ping)**; **Editar** muda isso depois, e a varredura roda de novo. | Sim |
| Credenciais a tentar | A segunda etapa de uma varredura SNMP: os conjuntos de credenciais a testar, em ordem. Cada host é consultado com cada conjunto até um responder, então adicione um conjunto por grupo de dispositivos que compartilham versão e community ou usuário v3. **Adicionar mais credenciais** adiciona um. | Quando o método é SNMP |

Recolhidos em **Mais campos** na primeira etapa, para as varreduras que precisam deles:

| Campo | Descrição | Padrão |
| --- | --- | --- |
| Nome | Para que serve a varredura, para você diferenciá-la das outras. A lista mostra o alvo da varredura quando ele está vazio. | Vazio |
| Consultar nomes do Windows (NetBIOS) | Pergunta a cada host sem nome de sistema SNMP o nome NetBIOS dele, o nome do computador Windows, via UDP 137. Esse nome prevalece sobre o nome de DNS reverso do host. Só endereços privados e sondas personalizadas; veja [Como os dispositivos descobertos recebem nome](#como-os-dispositivos-descobertos-recebem-nome). | Ativado |
| Nomear dispositivos pelo nome curto do host | Dá aos dispositivos importados o nome da primeira parte de um nome de host totalmente qualificado: `core-sw-01` em vez de `core-sw-01.corp.example.com`. | Desativado |
| Repetir esta varredura | Executa a varredura de novo em um intervalo, o **Intervalo de nova varredura (minutos)**, de pelo menos 15 minutos, para manter a descoberta em andamento; veja [as regras de importação automática](#importar-automaticamente-com-regras-de-importação-automática). Os hosts que uma varredura repetida encontra aguardam a sua revisão, a menos que uma regra de importação automática os encontre. Desativado, a varredura mostra **Sob demanda** e roda de novo sempre que você clicar em **Executar novamente**. | Desativado |

### Notação do alvo da varredura

O alvo da varredura aceita duas notações, ambas só IPv4. CIDR é uma sub-rede contígua:

```text
192.168.1.0/24
10.0.5.0/28
```

Os endereços de rede e de broadcast são pulados, então um `/24` varre 254 hosts. `/31` e `/32` não têm endereço de rede nem de broadcast a pular, então todos os endereços deles são varridos.

Em uma faixa de octetos, qualquer um dos quatro octetos pode ser uma faixa inclusiva `low-high` em vez de um único número:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Cada endereço do resultado é varrido, e nenhum é tratado como endereço de rede ou de broadcast, porque não há comprimento de prefixo do qual deduzi-lo: `10.0.0.0-255` inclui `10.0.0.0` e `10.0.0.255`.

- Cada octeto é um número de 0 a 255, ou uma faixa cujo limite inferior vem primeiro. `10.22-16.0.1` é recusado como faixa invertida em vez de, em silêncio, não varrer nada.
- Um endereço avulso (`10.0.0.5`) varre exatamente esse host.
- Uma varredura cobre no máximo 32.768 endereços. Um alvo maior é recusado ao salvar a varredura: divida-o em várias varreduras ou estreite as faixas.

Os alvos são verificados ao salvar a varredura, então um erro de digitação aparece no formulário e não minutos depois como uma varredura com falha.

As faixas de octetos existem para redes que não têm o formato de blocos CIDR. `10.16-22.0-255.51-66` varre de `.51` a `.66` em cada `/24` de `10.16` a `10.22`: 28.672 endereços. Escrito em CIDR, isso exige 1.792 varreduras, e o menor bloco CIDR que o contém (`10.16.0.0/13`) tem 512k endereços, 95% dos quais não valem a pena sondar.

### O que uma varredura importa

Todo host que uma varredura encontra é importado como dispositivo consultado pela sonda, com a sonda da varredura atribuída e a sondagem ativada, então ele tem um status desde a primeira sondagem. O que muda de um host para outro é o que vem com ele:

- Os hosts que responderam ao SNMP são importados com o endereço que respondeu como nome do host, o nome escolhido como descrito abaixo e as credenciais que responderam, então uma varredura v3 importa dispositivos prontos para o walk v3 que começam a coletar interfaces e inventário na hora.
- Os hosts que responderam ao ping mas não ao SNMP — todo host que uma [varredura ICMP](#varreduras-icmp) encontra, e os hosts que uma varredura SNMP não conseguiu identificar — são importados sem credenciais. A sonda envia ping a eles no agendamento deles; adicione credenciais depois, no dispositivo ou como um perfil nele ou no site dele, e a mesma sonda também começa a fazer o walk.

Um host já registrado como dispositivo é marcado como **Já adicionado** e nunca é importado duas vezes. Um host é associado ao dispositivo que a sonda da varredura conhece: um que ela consulta, ou então o único com esse endereço em um site onde ela consulta dispositivos ou é a sonda padrão. Cada filial pode ter o seu próprio `10.0.0.5`, então o dispositivo de outro site com o mesmo endereço não faz um host aparecer como **Já adicionado**. Uma sonda que não consulta nada e não é a sonda padrão de nenhum site o associa ao único dispositivo do projeto com esse endereço. Quando mais de um dispositivo tem esse endereço, a linha do host diz qual ele é e por quê, ou por que a sonda não consegue distingui-los, com links para os dispositivos. Quando a sonda não consegue saber qual de dois dispositivos com esse endereço encontrou, o host mostra **Já adicionado** e não pode ser selecionado: dê ao dispositivo certo o monitor dele pela página do próprio dispositivo. A sondagem dá um status a cada dispositivo importado; para saber quando um cair, dê a ele um monitor: escolha **Um monitor para cada dispositivo** ao importar, ou deixe uma [política de alertas](#políticas-de-alertas) dar um a cada dispositivo que ela cobre. Um host registrado que já tem um monitor mostra **Já monitorado** em vez disso, com um link para o monitor. Um que não tem monitor pode ser selecionado de novo para receber um: a importação dá ao dispositivo o monitor do modelo e não muda mais nada nele.

Quando os hosts que você importa incluem hosts SNMP, a etapa **Monitoramento** da importação oferece **Aplicar o modelo do fabricante de cada host SNMP na primeira sondagem (recomendado)**, ativado por padrão: cada dispositivo SNMP importado recebe o [modelo do fabricante](#modelos-de-saúde-dos-fabricantes) correspondente ao que o primeiro walk dele informa, os OIDs de saúde e as tabelas SNMP, exatamente como os dispositivos que uma regra de importação automática traz. Um dispositivo cujo fabricante não tem modelo fica como está. Desative o interruptor para um lote que deve começar sem ele.

### Importar o que uma varredura encontrou

**Revisar resultados** abre os hosts da varredura, os encontrados até agora se ela ainda estiver em andamento, em uma caixa de diálogo que os importa em três etapas:

1. A etapa **Escolher dispositivos** lista cada host com o nome que o dispositivo dele vai receber, o endereço e o fabricante; todos os hosts ainda não adicionados começam selecionados, e um host já adicionado sem monitor também pode ser selecionado, para receber um: ele então mostra **Recebe um monitor**. Pesquise por nome, nome DNS, endereço ou fabricante, ou digite uma sub-rede (`10.48.11.0/24`) ou uma faixa de octetos (`10.48.11-12.0-255`) para listar os hosts nela. **Resposta** (**SNMP** ou **Sem SNMP**) e **Nome** (**Com nome** ou **Somente endereço**) restringem mais a lista. A caixa de seleção acima da lista marca ou desmarca todos os hosts exibidos, em todas as páginas, e só os hosts selecionados que a lista exibe são importados.
2. A etapa **Monitoramento** pergunta, com **Verificar a cada**, com que frequência a sonda da varredura verifica os dispositivos, o que vira o **Polling Interval (Minutes)** de cada um, e quem fica sabendo quando um cai. **Somente status** os importa com um status e sem monitor. **Um monitor para cada dispositivo** dá a cada um um monitor a partir do modelo que você escolher em **Modelo de monitor**: o monitor de um modelo de dispositivo de rede lê as consultas do dispositivo, o de um modelo Ping, IP, Porta ou NTP verifica o próprio endereço do dispositivo com a sonda da varredura, conforme a programação do modelo, e o de um modelo de Site, API ou Certificado SSL verifica a URL do modelo da mesma forma, com o endereço de cada dispositivo como host e o esquema, a porta, o caminho e a query string como estão escritos. Modelos de outros tipos não conseguem verificar um dispositivo e não são listados; **Gerenciar modelos** abre seus modelos em uma nova aba, e um modelo que você adicionar lá aparece na lista quando você voltar. Antes da importação, a etapa mostra o que cada verificação do modelo gera: um incidente, um alerta ou só o status do monitor. As verificações de um modelo de dispositivo de rede que leem um walk SNMP aparecem em **Somente dispositivos SNMP**, porque hosts que responderam só ao ping recebem ping, mas não walk, até terem credenciais SNMP; quando todos os hosts responderam só ao ping, essas verificações cabem em uma linha. O modelo **Network device alert pack (recommended)** é oferecido primeiro, e um projeto que ainda não o tem o recebe ao importar. O resumo ao lado das opções diz o que a importação vai criar, inclusive os dispositivos que seu plano não tem mais espaço para monitorar, e conta separadamente dos novos os dispositivos já adicionados que recebem um monitor.
3. A etapa **Importar** conta dispositivos e monitores separadamente, à medida que cada um é criado, encontrado já existente ou falha. No fim, ela leva ao que criou e lista, sob o motivo, cada host que não importou e cada dispositivo que importou sem o monitor dele. Uma nova tentativa tenta de novo só os hosts que falharam e nunca cria nada duas vezes. **Interromper importação** para depois do host que está sendo importado e mantém o que foi criado.

A importação roda no servidor e age em seu nome: cada dispositivo e cada monitor é criado com as suas permissões, e o que você não pode criar é listado com o motivo. Você pode fechar a caixa de diálogo a qualquer momento: a linha da varredura mostra até onde a importação chegou, e **Ver progresso** a abre de novo. **Importar mais dispositivos** recomeça com os hosts que sobraram. Uma importação aceita até 5.000 hosts; importe uma varredura maior em partes, por sub-rede ou pelo que os hosts responderam. As importações de um projeto rodam uma de cada vez: uma pedida enquanto outra roda espera por ela.

### Executar uma varredura novamente

Uma varredura não se esgota na primeira execução. Para varrer a mesma faixa de novo, por exemplo depois de instalar dispositivos novos, clique em **Executar novamente** na linha da varredura, abaixo de quando ela rodou pela última vez. A mesma varredura roda de novo com o seu próprio alvo, a sua sonda, o seu método de varredura e as suas credenciais, então nenhuma segunda varredura é criada: a sua linha mostra **Na fila**, depois **Escaneando**, e os resultados da nova execução substituem os anteriores à medida que chegam. Os dispositivos que você já importou ficam como estão. Uma varredura que não se repete mostra **Sob demanda** na lista, e roda sempre que você clicar em **Executar novamente**.

**Executar novamente** aparece assim que uma execução termina, concluída ou com falha: enquanto uma varredura está na fila ou em andamento, o seu progresso ocupa o lugar do botão, e uma segunda execução é recusada. Uma execução também é recusada enquanto a sonda da varredura não está conectada ao OneUptime, para que a varredura mantenha os seus últimos resultados; inicie a sonda ou escolha outra sonda em **Editar**. Uma varredura que se repete mantém o seu agendamento: ela se repete com a mesma frequência de antes, e a sua próxima execução é contada a partir do fim desta. Executar uma varredura exige permissão para editar varreduras de descoberta; a sua linha mostra quem a executou por último, e os registros de auditoria anotam cada execução como sua. Uma chave de API com essa permissão também pode executar uma varredura, com `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Como os dispositivos descobertos recebem nome

Um host descoberto recebe o primeiro destes nomes que tiver:

1. O nome de sistema SNMP dele (`sysName`), o nome que o dispositivo informa para si mesmo. Um marcador como `localhost`, ou um endereço IP, não conta.
2. O nome NetBIOS dele, o nome do computador que um host Windows ou Samba informa para si mesmo, quando a varredura tem **Consultar nomes do Windows (NetBIOS)** ativado. Ele mantém as maiúsculas e minúsculas que o host informa: `WB0024KDS03`.
3. O nome de DNS reverso dele, o registro PTR que a sonda consulta depois da varredura.
4. O endereço IP dele.

Os nomes do próprio dispositivo vêm primeiro porque são os nomes que os responsáveis por ele usam: um host Windows chamado `WB0024KDS03` mantém esse nome mesmo quando a zona reversa o chama de `wb-0024-kds03.wbhq.com`. O nome de DNS reverso também é mantido: **Revisar resultados** o mostra ao lado do endereço, e o dispositivo o guarda como seu **Nome DNS**. O NetBIOS corta o nome de um computador em 15 caracteres, então um nome NetBIOS que é o começo de um nome de DNS reverso mais longo (`WB-0024-KITCHEN` para `wb-0024-kitchen-display-03.wbhq.com`) cede lugar ao nome de DNS reverso.

**Revisar resultados** mostra o nome que um dispositivo vai receber, e ele recebe o mesmo nome quer você o importe dali, quer uma [regra de importação automática](#importar-automaticamente-com-regras-de-importação-automática) o importe. O nome do host do dispositivo é sempre o endereço IP dele. Enquanto o nome de um dispositivo ainda for o que a descoberta deu a ele, a visão geral mostra de onde o nome veio como **Origem do nome**.

**Nomear dispositivos pelo nome curto do host** corta um nome totalmente qualificado no primeiro rótulo: `core-sw-01.corp.example.com` é importado como `core-sw-01`. Vale para um nome de DNS reverso e para um `sysName` que seja um nome de host totalmente qualificado; todo o resto (`Core Switch`, `ubuntu-22.04`, um endereço IP) fica como está. Muda só como os dispositivos se chamam, então nenhuma nova varredura é necessária: **Revisar resultados** e as regras de importação automática o usam na próxima vez que dão nome a um host, e os dispositivos já importados mantêm os seus nomes.

Um dispositivo importado de um host com nome de DNS reverso guarda o nome completo como seu **Nome DNS**, use a varredura nomes curtos ou não. Ele aparece na visão geral do dispositivo, a busca da lista **Dispositivos** o encontra, e as regras de atribuição de site comparam padrões de nome de host com ele, então uma regra `*.store-0660.corp.example.com` continua posicionando um dispositivo cujo nome perdeu o domínio. Um nome NetBIOS nunca é guardado como DNS Name: o host o informa sobre si mesmo, e ele não é um registro DNS.

> [!WARNING]
> As regras de rótulos e de proprietários comparam o nome do dispositivo. Um padrão escrito para nomes DNS (`*.wbhq.com`) ou nomes completos (`*.corp.example.com`) não corresponde a um dispositivo com o próprio nome ou com o nome curto. As regras de atribuição de site também tentam o DNS Name, então continuam correspondendo.

Para encurtar dispositivos que você já importou, selecione-os na lista **Dispositivos** e use **Shorten Names to Hostname**. A confirmação mostra quantos dispositivos serão renomeados, com exemplos. Um dispositivo sem DNS Name guarda o nome completo como DNS Name, a menos que esse nome também seja o nome de sistema SNMP dele ou seja longo o bastante para ter sido cortado na importação. Um dispositivo é ignorado quando outro dispositivo já tem o nome curto dele, quando dois dispositivos selecionados receberiam o mesmo nome curto, ou quando o nome dele mudou depois que você o selecionou. As regras de atribuição de site são executadas de novo para cada dispositivo renomeado; as de rótulos e de proprietários não, então use [Run Now](/docs/configuration/run-rules-now) em uma regra que compare nomes de dispositivos. Os monitores Ping existentes mantêm os seus nomes, e as séries de métricas rotuladas com o nome do dispositivo começam uma nova série com o novo nome.

:::details Nomes NetBIOS: como a consulta funciona
Hosts Windows e Samba muitas vezes não têm agente SNMP, então, sem isto, eles apareceriam com um nome de DNS reverso que os responsáveis talvez não usem, ou pelo endereço. Com **Consultar nomes do Windows (NetBIOS)** ativado, a sonda pergunta a cada host sem nome de sistema SNMP o nome NetBIOS dele depois da varredura, com uma consulta NBSTAT para UDP 137, primeiro os hosts sem nome de DNS reverso. A opção vem ativada nas varreduras novas e desativada nas criadas antes de ela existir; ativá-la ou desativá-la mantém os resultados da varredura e passa a valer na próxima execução da varredura. Ela funciona na base do melhor esforço:

- Só são consultados hosts em endereços privados (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) e de NAT de operadora (`100.64.0.0/10`). Endereços públicos nunca são.
- As sondas globais nunca enviam as consultas, diga a varredura o que disser. Execute a varredura a partir de uma [sonda personalizada](/docs/probe/custom-probe) dentro da rede, e libere UDP 137 a partir da sonda e as respostas de volta.
- O nome mantém as maiúsculas e minúsculas que o host informa (`FILESRV01`), e só é usado quando tem de 1 a 15 caracteres, é um rótulo de nome de host válido e contém uma letra.
- A consulta pergunta a no máximo 2.000 hosts por varredura e acrescenta até cerca de um minuto ao final da varredura. Uma sonda personalizada pode aumentar o número de hosts com `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. Quando o limite ou o tempo a interrompem antes do fim, a mensagem de status da varredura diz quantos hosts não foram consultados, e um host que não responde mantém como nome o seu nome de DNS reverso, ou o endereço.
- Consultas NBSTAT a muitos hosts podem disparar regras de detecção de intrusão. Desative a opção em varreduras de redes onde isso importa, ou avise antes a sua equipe de segurança.
:::

:::details Quando um host não tem nome
Um host listado pelo endereço em **Revisar resultados** mostra **Nenhum nome encontrado** e um (i) ao lado. Passe o mouse sobre o (i), ou dê foco a ele, para ver o que cada forma de dar nome a ele retornou:

- SNMP: a varredura não verificou o SNMP, o host não respondeu, ou respondeu sem nome de sistema ou com um que não pode ser um nome, como `localhost` ou um endereço IP.
- NetBIOS: a opção está desativada para a varredura, a varredura rodou em uma sonda global, o endereço não foi consultado (um endereço público, ou o limite de hosts ou de tempo foi atingido), ou o host não respondeu em UDP 137.
- DNS reverso: o servidor DNS da sonda não tem registro PTR para o endereço, retornou um que não é um nome de host válido, não respondeu a tempo, falhou (SERVFAIL), recusou a consulta ou não pôde ser alcançado; ou o endereço nunca foi consultado, porque a varredura ficou sem tempo para as consultas de nomes ou o servidor DNS não estava respondendo.

A sonda consulta nomes pelos próprios servidores DNS, os de `/etc/resolv.conf` onde ela roda: os do host nas sondas do Docker Compose incluídas, o DNS do cluster em uma sonda no Kubernetes. Eles podem não ser os servidores que a sua estação de trabalho consulta, então, quando um host que você sabe que tem registro PTR não mostra nenhum, execute `oneuptime lookup <address>` [dentro do contêiner ou do pod da sonda](/docs/probe/custom-probe#testar-de-dentro-da-sonda) para ver o que cada um dos servidores DNS dela responde. Uma consulta que expira ou falha é repetida uma vez enquanto durar o tempo da varredura para consultas de nomes, perguntando a cada servidor de nomes configurado por vez (até três), e só o "sem registro PTR" do primeiro servidor de nomes é definitivo. Quando as consultas continuam falhando, a mensagem de status da varredura diz para quantos hosts, e uma nova varredura tenta de novo. Os nomes do `/etc/hosts` da sonda são usados antes de perguntar ao DNS.
:::

:::details Nomes melhores encontrados depois
Uma varredura nem sempre encontra o melhor nome de um host na primeira vez. Os resultados parciais que uma varredura em andamento envia não trazem nomes, porque os nomes de DNS reverso e NetBIOS são consultados uma vez, depois da varredura, então um host importado a partir deles — por uma regra de importação automática, ou de **Revisar resultados** enquanto a varredura ainda está em andamento — recebe primeiro o nome do seu endereço IP. Uma resposta NetBIOS pode se perder, e um host pode ganhar um agente SNMP depois de importado.

Por isso, um dispositivo que a descoberta nomeou lembra de onde o nome dele veio. Quando uma varredura concluída do endereço dele encontra um nome melhor — o nome de sistema SNMP ou o nome NetBIOS em vez do nome de DNS reverso, qualquer nome em vez do endereço IP —, o dispositivo é renomeado com o nome que uma importação daria a ele agora, e o DNS Name dele é preenchido se não houver um. Se outro dispositivo já tiver esse nome, o dispositivo recebe o nome com o endereço entre parênteses (`FILESRV01 (10.0.0.5)`), e se esse também estiver ocupado, ele mantém o nome. Uma varredura altera apenas o dispositivo que a sonda dela conhece nesse endereço, aquele que faz um host aparecer como **Já adicionado**: o dispositivo de outro site com o mesmo endereço mantém o nome e os detalhes dele, e quando a sonda não consegue dizer qual de vários dispositivos encontrou, nenhum deles é alterado.

Um nome só melhora: um dispositivo mantém o nome quando o registro DNS dele muda, ou quando uma varredura posterior não recebe resposta NetBIOS. Um dispositivo com nome DNS só é renomeado por uma varredura que encontra esse mesmo nome DNS no endereço dele, então, quando o endereço agora pertence a outra máquina (uma concessão DHCP que mudou, por exemplo), o dispositivo não assume o nome dessa máquina. Um dispositivo que você renomeou — na página de Configurações dele, pela API ou com **Shorten Names to Hostname** — nunca é renomeado por uma varredura, nem um dispositivo que uma [regra de nomenclatura](#nomear-dispositivos-pela-sua-convenção-de-nomenclatura) nomeou. Os dispositivos importados antes de a descoberta registrar de onde vinham os nomes mantêm os seus nomes, exceto um que uma varredura ainda em andamento importou pelo endereço IP, que é renomeado quando essa varredura é concluída.
:::

### Nomear dispositivos pela sua convenção de nomenclatura

Quando os seus dispositivos seguem uma convenção de nomenclatura própria — `UN1216MNUPLR01` é o player de menu da unidade 1216 —, escreva-a como **regras de nomenclatura** em **Rede → Regras → Regras de nomenclatura**, e a descoberta passa a dar nome aos dispositivos por ela, e não pelo que encontra. Uma regra diz quais dispositivos (uma faixa de IPs, o nome descoberto, o endereço MAC, o fabricante e o site, com as mesmas condições de todas as regras de rede) e como eles se chamam: um **padrão de nome**, um texto em que as partes que mudam de um dispositivo para outro ficam entre chaves.

| Marcador | É substituído por | Exemplo |
| --- | --- | --- |
| `{site.code}` | O **Código do site** do site a que o dispositivo pertence (defina-o nas configurações do site) | `1216` |
| `{site}` | O nome do site do dispositivo | `Unit 1216` |
| `{discoveredName}` | O nome que a descoberta encontrou, como descrito acima | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | O endereço IP, ou uma das suas quatro partes | `51` |
| `{mac}` | O endereço MAC, 12 dígitos e letras | `00050BB07FFC` |
| `{vendor}` | Quem fabricou o dispositivo | `SICOM Systems` |
| `{lookup}` | O valor que a tabela de consulta da regra dá ao dispositivo | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | O menor número que torna o nome único: `1`, `01`, `001` | `01` |

Um marcador pode ser seguido de filtros, um depois do outro: `upper`, `lower`, `first:N`, `last:N`, `digits` e `nospaces`. `{vendor|first:3|upper}` é `SIC`, e `{site|digits}` é `1216` para um site chamado "Unit 1216". O formulário da regra oferece cada marcador como um botão e dá nome a um dispositivo de exemplo enquanto você digita.

Algumas convenções são uma tabela, e não uma fórmula: na sub-rede de cada unidade, o dispositivo em `.51` é o player de menu `MNUPLR01`, e o que está em `.151` é a tela esquerda `MNUSCR01`. Abra **Tabela de consulta** na etapa **Nome** da regra, escolha qual é a chave da tabela — a última parte do endereço IP, o endereço IP, o endereço MAC ou o nome descoberto — e digite as linhas, cole duas colunas de uma planilha ou importe um arquivo CSV (**Exportar CSV** salva a tabela de volta em um arquivo). Assim, `UN{site.code}{lookup}` dá nome aos painéis de menu de todas as unidades com uma única regra.

As regras são testadas a partir do topo da lista, e você as arrasta para mudar a ordem. A primeira regra habilitada que corresponde a um dispositivo, e que tem todos os valores de que o padrão dela precisa, dá nome a ele. Um dispositivo que uma regra não consegue nomear — o site dele não tem código, o endereço dele não tem linha na tabela de consulta — fica para a próxima regra. Os nomes de dispositivos são únicos em um projeto, então um padrão com número pega o menor número ainda livre — `UN{site.code}DRTPLR{nn}` conta a partir de `01` em cada unidade — e um padrão sem número cujo nome outro dispositivo já tem deixa o dispositivo com o nome descoberto.

As regras dão nome a um dispositivo quando ele é importado: de **Revisar resultados**, de **Dispositivos descobertos** com **Adicionar ao monitoramento** e pelas regras de importação automática. **Revisar resultados** mostra, sob cada host, o nome com que o dispositivo será criado — **Será chamado** `UN1216DRTPLR02` — ou por que uma regra não consegue nomeá-lo, e **Adicionar ao monitoramento** lista os nomes da mesma forma. Um dispositivo que uma regra nomeia guarda o nome que a descoberta encontrou como seu **Nome descoberto** e é criado no site que as regras de atribuição de site dão a ele, então o nome e o site dele sempre combinam. Uma varredura posterior nunca o renomeia, mesmo quando encontra um nome melhor. Um dispositivo que ainda tem o nome que a descoberta lhe deu, como um que foi importado com o endereço IP dele enquanto a varredura ainda estava em andamento, é nomeado pelas regras quando uma varredura concluída encontra um nome melhor para ele.

Para adequar às regras os dispositivos que você já tem, aperte **Aplicar aos dispositivos existentes** na página Regras de nomenclatura, ou selecione dispositivos na lista **Dispositivos** e use **Aplicar regras de nomenclatura**. Nada é renomeado até você confirmar: a prévia lista cada dispositivo cujo nome não segue as regras, com o nome que ele receberia, os dispositivos que uma regra ainda não consegue nomear, com o motivo, e conta os dispositivos que já as seguem. Os dispositivos nomeados pela descoberta ou por uma regra vêm marcados; os dispositivos cujos nomes alguém digitou aparecem desmarcados, então um nome que uma pessoa escolheu só muda quando você o marca. Um dispositivo que já leva um número do seu padrão mantém esse número. Aplicar as regras exige permissão para editar as regras de nomenclatura e para editar todos os dispositivos de rede do projeto.

### Importar automaticamente com regras de importação automática

Revisar cada varredura à mão não escala além das primeiras sub-redes. **Rede → Regras → Regras de importação automática** é onde você escreve a importação uma vez: uma regra diz quais hosts descobertos reivindicar (uma faixa de IPs, e padrões opcionais de nome de sistema, descrição e `sysObjectID`) e, opcionalmente, qual modelo de monitor e qual [OID Collection Template](#modelos-de-coleta-de-oid) os dispositivos que ela importa recebem. O monitor de um modelo de dispositivo de rede lê as consultas de cada dispositivo, o de um modelo Ping, IP, Porta ou NTP verifica o próprio endereço de cada dispositivo, e o de um modelo de Site, API ou Certificado SSL verifica a URL do modelo com o endereço de cada dispositivo como host. Um dispositivo que o projeto já tem também recebe o monitor do modelo, a menos que já tenha um: um monitor do mesmo modelo, ou do mesmo tipo que verifica a mesma coisa, criado para ele, associado a ele, vinculado a ele ou que o vigia. Um monitor de outro tipo, ou um monitor de dispositivo de rede de outro modelo ou de nenhum, nunca impede isso, então um dispositivo nunca recebe o mesmo monitor duas vezes, e nunca fica sem aquele que a regra dá. Um monitor que a regra criou continua contando depois que alguém o move para outro modelo ou o desvincula, então a regra nunca volta a criá-lo. Uma regra marcada como exclusão não reivindica nada e veta as outras: é assim que impressoras e telefones são separados de uma regra de sub-rede ampla.

Apontar uma regra para outro modelo do mesmo tipo oferece mover para lá primeiro os monitores dos dispositivos dela, e essa é a opção recomendada. As outras alterações da regra são salvas na hora, os monitores são movidos no servidor, cada um mantendo nome, histórico, rótulos, proprietários e incidentes, e a regra passa a usar o novo modelo quando todos eles estão nele, então ela nunca dá a um dispositivo um segundo monitor. A página mostra o progresso da mudança, com **Parar** e **Tentar novamente**. **Salvar sem mover** aponta a regra para o novo modelo agora e deixa os monitores como estão: cada dispositivo mantém o seu monitor e recebe o do novo modelo ao lado.

Em uma regra, **Verificar a cada** define com que frequência a sonda da varredura consulta cada dispositivo que a regra importa, como **Verificar a cada** faz quando você importa de **Revisar resultados**; vazio, é a cada 5 minutos. Uma regra com **Incluir hosts só de ping** ativado também importa hosts que responderam só ao ping, entre eles todo host que uma [varredura ICMP](#varreduras-icmp) encontra, e também dá a eles o modelo de monitor dela: a sonda envia ping a eles, então as verificações do modelo sobre se um dispositivo está no ar e sobre os traps que ele envia funcionam para eles na hora, e as verificações que leem um walk SNMP, assim que o dispositivo tiver credenciais.

As regras não têm agendamento próprio e não precisam de um. As regras habilitadas rodam sozinhas sobre os resultados de cada varredura conforme eles chegam, incluindo os resultados parciais que uma varredura longa envia enquanto ainda está em andamento, então os hosts são importados até um minuto depois de encontrados, e não no fim da faixa. Ative **Repetir esta varredura** em uma varredura de descoberta e o par vira um arranjo permanente: a varredura percorre a sua faixa de novo no seu intervalo, e cada host novo que ela encontra é importado sem que ninguém aperte nada.

Salvar uma regra também a aplica aos resultados que o projeto já tem: uma regra que você escreve ou habilita hoje alcança em cerca de um minuto os hosts descobertos nas últimas 24 horas, então uma regra escrita depois de uma varredura não fica esperando a varredura rodar de novo. Os resultados mais antigos não são tocados, porque importar um parque descoberto no mês passado é uma decisão, não um efeito colateral de salvar uma regra. Para importar o que uma faixa contém hoje, clique em **Executar novamente** na sua varredura: os resultados novos são recentes, e as regras os importam no minuto seguinte à sua chegada. Para importar os resultados antigos como estão, use os dois botões de uma regra, que alcançam cada varredura do projeto, por mais antiga que seja:

- **Simulação** avalia cada varredura concluída e informa o que a regra importaria e monitoraria. Nada é gravado, então é a forma segura de ver o que uma regra reivindicaria antes de habilitá-la em um parque em produção. Uma regra desabilitada pode passar por simulação; só uma execução real exige que ela esteja habilitada, e é por isso que uma regra criada no painel começa com **Habilitado** desativado: faça a simulação e depois a ative.
- **Executar regra** faz a mesma avaliação e realiza a importação.

**Quem pode executar uma regra.** Uma execução alcança cada varredura do projeto, então apertar **Simulação** ou **Executar regra** exige permissões que alcancem o projeto inteiro: permissão para editar a regra, para criar dispositivos de rede e - quando a regra tem um modelo de monitor - para criar monitores, cada uma com escopo em todos os recursos do projeto. Uma permissão restrita a rótulos ou a dispositivos próprios não basta, e um bloqueio de equipe com rótulos sobre a criação de dispositivos ou monitores recusa a execução. O **Executar agora** de uma regra de atribuição de site ou de rótulos de dispositivos exige permissão para editar a regra e para editar dispositivos de rede, alcançando o projeto inteiro da mesma forma (veja [Executar regras em recursos existentes](/docs/configuration/run-rules-now#antes-de-começar), que nomeia cada permissão).

Parques grandes são importados em lotes cadenciados. Criar um dispositivo ou um monitor passa por todo o pipeline — atribuição de site, proprietários, rótulos e, nos monitores, o plano, o status e o trabalho das páginas de status —, então uma execução cria algumas centenas de cada vez, e não dezenas de milhares de uma só vez. Um clique em **Executar regra** conduz quantos lotes o parque precisar e informa o total, então uma varredura de 900 roteadores é um clique só. Se uma execução para com trabalho pendente, o relatório diz exatamente quanto ("Stopped at the run cap with 409 active monitors still to create"), e apertar o botão de novo continua: hosts já importados e monitores já criados são ignorados, então executar de novo nunca adiciona em dobro.

Dispositivos e monitores são trabalhos separados com limites separados: uma regra que ganha um modelo de monitor depois que os dispositivos dela foram importados não cria nenhum dispositivo, só monitores, e o relatório dela diz isso.

### Varreduras ICMP

Com **ICMP (ping)** como **Método de varredura**, com o qual uma varredura nova começa, a varredura é uma simples varredura ICMP: ela envia ping a cada endereço da faixa, informa os que responderam e não envia nenhum pacote SNMP. O formulário não tem a etapa Credenciais SNMP, então é uma única página com **Iniciar varredura**, e nenhuma versão, community string ou credencial v3 é pedida ou guardada na varredura.

Você pode mudar o método depois, em **Editar** na varredura. Um método mudado executa a varredura de novo: os hosts que a última execução encontrou são apagados, e os dispositivos que você já importou ficam como estão.

Recorra a uma quando:

- Você não tem credenciais SNMP para a faixa: um laboratório, a rede de um locatário, uma sub-rede que você herdou. Uma varredura ICMP diz o que está vivo ali sem que você precise antes adivinhar uma community string.
- Você quer um inventário, e não uma verificação de identidade: o que responde nesta faixa, não qual modelo é. Ela também é a mais rápida das duas, porque pula a consulta SNMP e o timeout por host nos hosts que respondem ao ping, mas não vão falar SNMP com você.

Duas coisas a saber antes de executar uma:

- A sonda precisa de um ambiente de execução que permita ICMP. A varredura faz o ping com `fping`, um único processo para milhares de endereços, e dá a cada endereço os dois ecos com um segundo de intervalo que o `ping` daria. Quando o `fping` está ausente ou falha, ela executa em vez disso o `ping` do sistema operacional uma vez por endereço, o que custa mais CPU à sonda. Os dois precisam da capability `NET_RAW` ou de um `net.ipv4.ping_group_range` que inclua o usuário da sonda (`fping` a partir da versão 5.2). As implantações do próprio OneUptime têm uma coisa ou outra: `docker-compose.base.yml` adiciona a capability, o chart do Helm define o intervalo, e a imagem da sonda tem os dois programas. Uma falha aqui geralmente significa que um `securityContext` do Kubernetes endurecido impede a sonda de fazer ping, ou que uma imagem de sonda personalizada deixou de fora tanto o `fping` quanto o `ping`. Uma varredura ICMP não tem então mais nada a tentar, então ela falha com uma mensagem que diz isso, em vez de informar uma faixa vazia. Se o ping parar de funcionar no meio do caminho, a varredura mantém os hosts que já confirmou e informa que a faixa não foi totalmente verificada.
- Tudo o que ela encontra é importado como dispositivo consultado pela sonda sem credenciais, que recebe ping da sonda da varredura desde a primeira sondagem. Adicione credenciais, no dispositivo ou como um perfil nele ou no site dele, quando as tiver, e a sonda começa também a fazer o walk do dispositivo.

Uma varredura ICMP encontra apenas hosts que respondem ao eco ICMP. Hosts que descartam ping (hosts Windows por padrão, e muitas vezes VLANs de gerenciamento) ficam invisíveis para ela mesmo quando respondem a SNMP. Uma varredura SNMP cobre esse caso: quando a passada de ping dela não encontra nenhum equipamento que responda a SNMP, ela volta e consulta via SNMP também os endereços silenciosos. Então, se você espera dispositivos gerenciados em uma faixa e uma varredura ICMP volta vazia, mude o **Método de varredura** dela para **SNMP**.

## Alertas

A sondagem dá a você status, inventário e gráficos. Incidentes, alertas e acionamentos precisam de um monitor, e há duas formas de ter um: uma política de alertas que mantém um monitor em cada dispositivo de um conjunto, ou um monitor que você cria para um dispositivo.

### Políticas de alertas

**Rede → Configurações → Políticas de alerta** é onde os alertas de uma frota são escritos uma vez. Uma política diz quais dispositivos (um escopo de sites, funções de dispositivo e rótulos) e sobre o que eles alertam (um modelo de monitor de dispositivo de rede), então "todo switch de armazém abre um incidente quando fica inacessível" é uma linha, e não duzentos monitores.

```mermaid title="O que uma política de alertas mantém"
flowchart TB
    Scope["Escopo: sites, funções<br/>e rótulos"]
    Template["Modelo de monitor de<br/>dispositivo de rede"]
    Match["Cada dispositivo consultado pela<br/>sonda que corresponde ao escopo"]
    Monitors["Um monitor por dispositivo,<br/>com o nome dele"]
    Alerts["Incidentes e alertas"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Critério atendido"| Alerts
```

O OneUptime então mantém um monitor de dispositivo de rede por dispositivo correspondente, criado a partir do modelo, conforme os dispositivos são adicionados, movidos entre sites, rerrotulados, arquivados e removidos; o switch número duzentos e um é coberto no momento em que é descoberto. Uma mudança em poucos dispositivos é aplicada na hora, e uma passada a cada cinco minutos traz as mudanças maiores, como mover mil dispositivos para um site.

- **Escopo** é E entre os tipos e OU dentro de um tipo: um dispositivo precisa corresponder aos sites e às funções e aos rótulos, onde "no site A ou no site B" é atendido por qualquer um dos dois. Um tipo vazio corresponde a tudo, então uma política com todos os tipos vazios cobre cada dispositivo do projeto, e a tabela mostra **Todos os dispositivos** ao lado dela.
- Só são cobertos os dispositivos consultados pela sonda que têm uma sonda. Um dispositivo com a substituição por monitor vinculado já tem um monitor próprio, e um dispositivo arquivado é deixado de lado.
- Os monitores provisionados recebem o nome do dispositivo e são mantidos alinhados ao modelo: edite os critérios do modelo e cada monitor acompanha; edite à mão um monitor provisionado e a próxima sincronização o sobrescreve. Desabilitar uma política coloca os monitores dela em repouso sem excluí-los; excluir uma política exclui os monitores que ela provisionou.
- O que alguém liga ou desliga à mão fica assim. Um monitor provisionado que alguém desligou continua desligado até alguém ligá-lo de novo, mude o que mudar na política ou no dispositivo: habilitar de novo uma política desabilitada liga apenas os monitores que a desabilitação tinha desligado. Um que alguém liga enquanto a política está desabilitada continua funcionando.
- Um monitor provisionado que alguém move para outro modelo, ou desvincula do modelo da política, passa a ser dessa pessoa: a política o libera, nunca o substitui nem o exclui, e não dá ao dispositivo dele nenhum outro monitor. Veja [Modelos de monitor](/docs/monitor/monitor-templates).
- Apontar uma política para outro modelo move os monitores dela para lá em vez de substituí-los. Antes de salvar, o formulário diz quantos monitores são movidos: cada um recebe os critérios, o intervalo e a concordância de sondas do novo modelo, mantém nome, histórico, rótulos, proprietários e incidentes, e continua sendo da política. A mudança é executada no servidor, com o progresso mostrado na página, e um monitor que alguém moveu ou desvinculou nesse meio-tempo fica como essa pessoa escolheu.
- Um modelo só pode sustentar uma política, e não pode ao mesmo tempo ser escolhido por uma regra de importação automática, porque um monitor provisionado pertence a um dispositivo e a um modelo. O formulário recusa essas escolhas com uma frase. Uma política sobrevive ao seu modelo: ela mantém nome e escopo, não provisiona nada até outro modelo ser escolhido, e aparece sem modelo na tabela.

> [!IMPORTANT]
> Cada monitor que uma política provisiona conta para o seu plano. Uma política sobre um parque grande são muitos monitores a partir de um único salvamento, então a confirmação da política recomendada informa a contagem de dispositivos do projeto antes de criar qualquer coisa.

A coluna **Covered Devices** da tabela mostra **Ainda não contado** até a primeira sincronização da política, e **Última sincronização** diz quando foi, ou por que falhou.

Sem nenhuma política ainda, a página oferece **Create the recommended policy**: um modelo de monitor **Network device alert pack (recommended)**, que carrega o [pacote de alertas recomendado](#pacote-de-alertas-recomendado), e uma política **Alert on every device** que o aplica ao projeto inteiro. O modelo é reencontrado por um marcador na descrição dele, então a ação nunca cria uma segunda cópia, e ele é um modelo de monitor que você também pode usar para os monitores que cria. Estreite depois o escopo da política se o projeto inteiro for demais.

### Um dispositivo de cada vez

Abra a página do dispositivo e clique em **Criar monitor** no cartão **Monitors alerting on this device**. O formulário do monitor abre com o tipo Dispositivo de rede e o dispositivo já escolhidos, e com o [pacote de alertas recomendado](#pacote-de-alertas-recomendado) preenchido: revise, defina as severidades e as políticas de plantão e salve.

A maioria dos switches, roteadores, firewalls e impressoras também oferece uma interface web no próprio endereço. **Monitorar a interface web**, no mesmo cartão, abre um monitor de **Site** para ela: `https://` no endereço do dispositivo, com **Permitir certificados autoassinados** ativado, já que a interface web de um dispositivo quase sempre usa um, verificado a partir da própria sonda do dispositivo e com o nome do dispositivo. Altere a URL se a interface responder em `http`, em outra porta ou sob um caminho, e então salve. O cartão lista o monitor enquanto o nome dele contiver o nome do dispositivo e a URL estiver no endereço do dispositivo; ele não altera o status do dispositivo.

Para criar um a partir de **Monitores**:

1. Acesse **Monitores** e clique em **Criar monitor**.
2. Selecione **Dispositivo de rede** como tipo de monitor.
3. Escolha o dispositivo de rede sobre o qual alertar. Tudo o que diz respeito à coleta de dados — nome do host, credenciais, agendamento, walks de interfaces, OIDs de saúde — vem do dispositivo; o monitor só escolhe sobre o que alertar, por meio dos critérios dele.

Um monitor de dispositivo de rede não tem intervalo próprio: ele é avaliado sempre que chegam os resultados de sondagem do dispositivo, e sempre que chega um trap do dispositivo.

Quando as sondagens param, o monitor continua sendo avaliado. Quando um dispositivo passa três intervalos de sondagem, e pelo menos dez minutos, sem uma sondagem, seus monitores são avaliados uma vez, a cada vez que as sondagens param, como uma sondagem que não conseguiu alcançá-lo (uma verificação roda a cada cinco minutos): um critério que corresponde a **Dispositivo SNMP online** ou **Dispositivo acessível (ICMP)** como False, como **Device unreachable**, dispara, e o incidente diz por que nenhuma sondagem chegou, por exemplo que a sonda está fora do ar ou que o dispositivo não tem sonda. Um dispositivo com a sondagem desativada, ou com a [substituição por monitor vinculado](#a-substituição-por-monitor-vinculado), fica de fora. A próxima sondagem avalia o monitor como de costume. Uma sonda atrasada, porém, não é um dispositivo fora do ar: ela consulta primeiro os dispositivos que esperam há mais tempo, e os demais aguardam a sua vez, então, enquanto a sonda de um dispositivo está conectada e atrasada, o dispositivo pode ficar sem sondagem por tanto tempo a mais quanto a sonda está atrasada, mais cinco minutos. Com a sonda 20 minutos atrasada, um dispositivo consultado a cada 5 minutos tem 40 minutos. Até lá, seus monitores mantêm o status da última sondagem e não acionam ninguém, e a sondagem que alcança o dispositivo os avalia, então um dispositivo fora do ar abre o seu incidente nesse momento. Um dispositivo que fica sem sondagem por mais tempo do que o atraso da sonda explica é avaliado como inacessível, e o incidente diz que o atraso não explica a espera. Na primeira vez que uma sonda segura os monitores dos seus dispositivos enquanto está atrasada, seus proprietários, ou os Proprietários do projeto quando ela não tem nenhum, são avisados uma vez, como quando ela se desconecta, com quanto ela está atrasada e quantos dos seus dispositivos esperam. Para acionar alguém sempre que uma sonda atrasar, use um monitor de status de sondas. Uma sonda desconectada não está atrasada: os dispositivos dela são avaliados como inacessíveis após três intervalos de sondagem, como acima.

Um monitor que você cria para um dispositivo fica associado a ele: o que você cria a partir do cartão, e o que você cria a partir de **Monitores** para o endereço de um dispositivo que suas sondas conhecem, encontrado como os hosts de uma varredura: um dispositivo que elas consultam, ou então o único com esse endereço em um site onde elas consultam dispositivos ou são a sonda padrão. Sondas que não consultam nada e não são a sonda padrão de nenhum site só o associam a um dispositivo sem site que seja o único do projeto com esse endereço, então um monitor nunca é associado por palpite ao dispositivo de outro site. Em qualquer outro caso, escolha o dispositivo em **Dispositivo de rede**, na seção **Mais campos** do formulário, ou altere-o depois no cartão **Detalhes** do monitor. **Adicionar monitor existente**, no cartão do dispositivo, associa um monitor que você criou antes. Um monitor associado aparece nas páginas do dispositivo, o que ele gera é vinculado ao dispositivo, e uma importação ou uma regra de importação automática o conta, então o dispositivo nunca recebe um segundo monitor igual. **Remover**, na linha de um monitor associado, desfaz a associação depois que você confirma: ele deixa de aparecer no dispositivo, o que ele gerar daí em diante não fica vinculado ao dispositivo, e as importações e as regras de importação automática deixam de contá-lo. O próprio monitor continua verificando, sem mudanças. Um monitor que o dispositivo lista por outro motivo, como um que uma importação criou para ele ou o monitor ao qual ele está vinculado, não tem **Remover**. Quando as sondas de um monitor mudam, o OneUptime refaz a associação dele da mesma forma. Um monitor sem dispositivo associado é associado ao dispositivo que suas sondas agora veem. Uma associação feita pelo OneUptime passa para esse dispositivo, ou é desfeita quando elas não veem nenhum ou não conseguem distinguir dois. Uma associação que você fez ou desfez fica como você a deixou, assim como uma feita antes de o OneUptime passar a registrar quem a fez. Cada mudança é anotada no feed do monitor. Abaixo dos monitores do dispositivo, o cartão dele lista os monitores que verificam o endereço dele mas não estão associados a nenhum dispositivo. **Adicionar** associa um cujas sondas veem este dispositivo. Um cujas sondas não conseguem distingui-lo de outro dispositivo com esse endereço, ou que não consultam nenhum dispositivo e não são a sonda padrão de nenhum site, diz por quê e nomeia os outros dispositivos: se ele verificar este dispositivo, associe-o com **Adicionar monitor existente**.

### Incidentes e alertas de um dispositivo

Um incidente ou um alerta pode ser sobre um dispositivo de rede. Escolha o dispositivo em **Outros recursos afetados** ao declarar um incidente ou criar um alerta, ou deixe que um monitor o vincule: o que um monitor gera é vinculado ao dispositivo sobre o qual ele informa — o dispositivo que um monitor de dispositivo de rede vigia, o dispositivo vinculado ao monitor, o dispositivo para o qual uma importação de descoberta criou o monitor, e o dispositivo ao qual está associado um monitor que você criou.

As páginas **Incidentes** e **Alertas** do dispositivo, em **Atividade** no menu dele, listam o que está vinculado a ele, e o menu e a visão geral do dispositivo contam os abertos. **Declarar incidente** e **Criar alerta** nessas páginas começam com o dispositivo já escolhido.

### Padrões de campos personalizados

Se o seu projeto define campos personalizados de monitor — fabricante, item de configuração, serviço responsável, o que o seu CMDB precisar —, um modelo de monitor pode preenchê-los. Abra o modelo em **Monitores → Configurações → Modelos** e defina os **Valores padrão de campos personalizados** dele.

Todo monitor criado a partir desse modelo depois disso carrega esses valores: os que você cria com **Criar Monitor a partir de Modelo**, e os que uma regra de importação automática ou uma política de alertas cria quando uma [varredura de descoberta](#descobrir-dispositivos-com-uma-varredura-de-rede) traz mil dispositivos de uma vez.

- Um campo deixado em branco no modelo não é um padrão: cada monitor continua respondendo por ele, então um modelo pode definir o fabricante para uma frota inteira de switches enquanto o item de configuração continua sendo de cada dispositivo.
- Os padrões valem quando um monitor é criado, não para monitores que já existem. **Sincronizar campos personalizados com os monitores vinculados**, no mesmo cartão, os leva para os monitores existentes. Ele sobrescreve os campos que o modelo define, incluindo valores digitados à mão, e a confirmação dele nomeia esses campos antes; os campos que o modelo deixa em branco nunca são tocados.

Um simples **Sincronizar a partir do Modelo** não mexe nos campos personalizados: enviar critérios ou um intervalo nunca regrava os valores dos seus monitores.

## Critérios de monitoramento

Os critérios verificam cada resultado de sondagem e cada trap, e abrem incidentes ou alertas.

### Tipos de filtro disponíveis

| Tipo de filtro | O que verifica | Em uma sondagem só com ping |
| --- | --- | --- |
| SNMP Device Is Online | Se o dispositivo está acessível, por ping ou SNMP: o mesmo veredicto do status dele. Apesar do nome, um dispositivo que responde ao ping está online enquanto o SNMP dele falha. | Avaliado |
| Device Is Reachable (ICMP) | Se o dispositivo respondeu ao ping da sonda dele nesta sondagem, independentemente do que o SNMP fez. | Avaliado |
| ICMP Response Time (in ms) | O tempo médio de ida e volta do ping da sondagem. Nenhum veredicto em uma sondagem cujo ping não recebeu eco de volta. | Avaliado |
| ICMP Packet Loss (in %) | A parcela das solicitações de eco do ping às quais o dispositivo não respondeu. | Avaliado |
| SNMP Walk Is Succeeding | Se o último walk SNMP deu certo. Falso é o estado "SNMP failing": acessível, mas as interfaces e o inventário pararam de ser atualizados. | Não avaliado |
| SNMP Response Time (in ms) | O tempo de resposta do walk em milissegundos, nunca o do ping. | Não avaliado |
| SNMP OID Value | O valor que um OID retornou. | Não avaliado |
| SNMP OID Exists | Se um OID retorna um valor. | Não avaliado |
| SNMP OID Rate (per second) | A rapidez com que um OID contador cresceu, por segundo, desde a sondagem anterior: um contador só cresce, então alerte sobre isto e não sobre o valor dele. Sem veredito até ser lido duas vezes. | Não avaliado |
| SNMP Interface Is Down | Verdadeiro quando uma interface habilitada administrativamente está fora do ar operacionalmente, ou quando o dispositivo não lista mais a interface que o critério nomeia. | Não avaliado |
| SNMP Interface Utilization (in %) | A utilização do enlace da interface mais carregada. | Não avaliado |
| SNMP Interface Errors (per second) | A taxa de erros da pior interface. | Não avaliado |
| SNMP Fibre Channel Counter (per second) | Um contador Fibre Channel das portas de um switch SAN — erros de CRC, quadros descartados, perda de crédito e os demais — por segundo, na pior porta do escopo; `*` dispara um alerta por porta. | Não avaliado |
| SNMP Transceiver Not Detected | Verdadeiro quando uma porta que tinha um óptico não informa nenhum por duas sondagens seguidas, enquanto a porta está habilitada. | Não avaliado |
| SNMP Transceiver Past Alarm Threshold | Verdadeiro quando a leitura de um óptico está no limite de alarme que o dispositivo informa ou além dele, ou o dispositivo sinaliza perda de sinal ou falha do transmissor. | Não avaliado |
| SNMP Transceiver Past Warning Threshold | O mesmo com os limites de aviso; um óptico além de um limite de alarme também conta. | Não avaliado |
| SNMP Transceiver RX Power Drop (in dB) | Quanto a potência recebida de um óptico está abaixo da melhor média diária dele nos últimos 30 dias. | Não avaliado |
| SNMP Transceiver Reading | Uma leitura — potência RX ou TX (dBm), temperatura (°C), tensão de alimentação (V) ou corrente de polarização (mA) — contra um valor seu, para dispositivos que não informam limites. Atendido quando qualquer lane de qualquer óptico no escopo corresponde. | Não avaliado |
| SNMP Table Value | Uma coluna de uma [tabela SNMP](#tabelas-snmp), linha a linha. Atendido quando qualquer linha no escopo corresponde; Row `*` gera um alerta por linha. | Não avaliado |
| SNMP Table Row Is Unhealthy | Verdadeiro quando uma linha no escopo tem um status fora dos valores saudáveis da coluna dela. Row `*` gera um alerta por linha. | Não avaliado |
| SNMP Table Row Count | Quantas linhas uma tabela, ou as linhas no escopo, tem. | Não avaliado |
| SNMP Trap Received (Trap OID) | Atendido quando chega do dispositivo um trap com o OID informado. | Disparado por traps |
| SNMP Trap Varbind Value | Os valores que um trap carrega, ou um varbind dele. | Disparado por traps |

Em uma sondagem sem walk, os critérios marcados "Não avaliado" não retornam veredicto, em vez de um veredicto de falha. Um critério que abre um incidente quando o tempo de resposta SNMP está alto demais não pode disparar em um dispositivo que só recebe ping, então um dispositivo só com ping vigiado por critérios baseados no walk nunca gera um falso alarme. Uma sondagem que não conseguiu ler as interfaces ou uma tabela do dispositivo, ou que não teve resposta por SNMP, também não dá veredicto sobre elas: um incidente aberto por uma delas continua aberto até que uma sondagem a leia de novo.

As verificações ICMP leem o ping que toda sondagem já envia a partir da sonda do dispositivo, ao lado do walk SNMP dele, então não precisam de monitor Ping nem de atualização da sonda. Elas podem ser avaliadas sobre um período de tempo, como as verificações de tempo de resposta. Uma sondagem de uma sonda antiga demais para fazer ping não tem veredicto sobre elas.

As verificações de interface precisam de **Walk Interfaces** ativado nas configurações de sondagem do dispositivo, como ele vem por padrão. As verificações de OID leem os OIDs de saúde configurados do dispositivo. Interfaces desabilitadas administrativamente estão fora do ar de propósito e nunca contam como falhas.

**Utilização da interface SNMP (em %)** também aceita **Anomalamente alto**, **Anomalamente baixo** e **Anômalo**, com **Sensibilidade** e **Janela de linha de base** como em um [Monitor de métricas](/docs/monitor/metrics-monitor). Cada interface no escopo é comparada com a própria utilização na mesma hora da semana em dias anteriores, como esta etapa do monitor a sondou, então um link de backup que roda no máximo toda noite é julgado pelas próprias noites, não pelas portas tranquilas ao lado. O incidente ou o alerta nomeia a interface mais distante da sua faixa, e quantas outras estão fora da delas. Uma interface ainda está aprendendo, e não gera nada, até que essa hora da semana tenha duas semanas do histórico dela.

A utilização sondada antes de cada etapa ter o próprio histórico não pertence a nenhuma etapa. Um monitor com uma só etapa a lê como sua, então não aprende de novo; um monitor com várias etapas a deixa de fora, e cada etapa aprende com as próprias sondagens. O histórico de uma interface vai tão longe quanto as métricas de monitores são mantidas: 30 dias, a menos que uma instalação auto-hospedada mude isso. Se forem mantidas por menos de duas semanas, um monitor com uma só etapa compara cada interface com a faixa de todas as suas interfaces juntas, e um monitor com várias etapas continua aprendendo.

Os critérios de tabela SNMP escolhem uma tabela, uma coluna (para SNMP Table Value) e um escopo de linhas. Vazio avalia todas as linhas como um único alerta combinado; `*` gera um alerta separado para cada linha, cada um se resolvendo sozinho e com o nome da sua linha; qualquer outra coisa aponta uma linha pelo nome ou pelo índice. Números são comparados como números, e texto tanto com o valor bruto quanto com o rótulo dele, então Diferente de `active` e Diferente de `1` pegam, os dois, um túnel Sophos fora do ar. Uma tabela cujo walk falhou nesta sondagem não é avaliada, em vez de ser lida como vazia, e os critérios de tabela avaliam só o walk atual, não um período de tempo.

Os critérios de transceptor têm escopo como as verificações de interface: vazio avalia todos os ópticos como um único alerta combinado, `*` gera um alerta separado para cada porta com um óptico (cada um se resolvendo sozinho e com o nome da sua porta), e qualquer outra coisa aponta uma porta pelo nome ou pelo alias. Eles avaliam os [transceptores](#transceptores) do dispositivo como estão nesta sondagem, que já carregam o histórico deles — há quantas sondagens um óptico está ausente, um mês de potência recebida —, então também não são avaliados sobre um período de tempo. Uma sondagem cuja leitura de transceptores falhou os deixa avaliando a última leitura válida, então um alerta aberto não se resolve em uma sondagem que não conseguiu olhar.

### Os critérios de um novo monitor

Um novo monitor de dispositivo de rede começa com três critérios. Eles são verificados em ordem, e o primeiro que corresponde define o status do monitor:

| Critério | Corresponde quando | Status | Gera |
| --- | --- | --- | --- |
| Offline | O dispositivo não responde nem ao ping nem ao SNMP: **Dispositivo SNMP online** é Falso. | Offline | Um incidente |
| SNMP falhando | O dispositivo responde ao ping, **Dispositivo acessível (ICMP)** é Verdadeiro, enquanto o walk dele falha, **Walk SNMP bem-sucedido** é Falso. | Online | Um alerta, com a severidade de aviso do projeto |
| Online | O dispositivo responde ao ping ou ao SNMP. | Online | Nada |

Se o SNMP falha, o dispositivo não está offline. Uma community string alterada, um agente SNMP parado ou uma ACL interrompe o walk em todos os dispositivos que atinge, enquanto cada um deles continua respondendo ao ping e encaminhando tráfego. Um problema de credenciais em 3.000 switches significa 3.000 alertas dizendo que o SNMP está falhando, com uma única coisa a corrigir, em vez de 3.000 dispositivos inoperantes nas suas páginas de status. O alerta se resolve na primeira sondagem cujo walk dá certo.

O critério "SNMP falhando" define ele mesmo o status como Online, então um dispositivo que ficou offline durante uma sondagem e voltou com o SNMP ainda falhando fica Online nessa sondagem, com o alerta.

Offline exige que os dois falhem, e não só o ping, porque um equipamento atrás de uma ACL que descarta o ICMP vindo da sonda ainda responde ao SNMP, e está ativo. Se todos os dispositivos que você vigia respondem ao ping, você pode fazer o seu Offline corresponder a **Dispositivo acessível (ICMP)** como Falso, e adicionar critérios **Tempo de resposta ICMP (em ms)** ou **Perda de pacotes ICMP (em %)** para um enlace lento ou com perdas. Um dispositivo que só recebe ping nunca é informado de que o SNMP dele está falhando: sem walk, esse critério não é avaliado.

Os monitores criados antes disso mantêm os critérios que têm. Para dar os novos critérios a um deles, adicione-os no formulário de critérios do monitor, ou no modelo a partir do qual os monitores são criados, e use **Sincronizar a partir do Modelo**.

### Pacote de alertas recomendado

Clique em **Add Recommended Alerts** no formulário de critérios para adicionar um conjunto pronto de critérios: os alertas que a maioria dos operadores de rede quer, sem montá-los à mão toda vez. O pacote vem preenchido quando você cria um monitor pela página do dispositivo, e é o que o modelo da política de alertas recomendada carrega.

| Critério | Dispara quando | Cria |
| --- | --- | --- |
| Device unreachable | O dispositivo para de responder ao ping e ao SNMP. | Incidente |
| SNMP walk failing | O dispositivo responde ao ping, mas o walk SNMP dele está falhando. Ele mantém o monitor online. | Alerta |
| Interface down | Uma interface habilitada administrativamente fica fora do ar operacionalmente. | Incidente |
| Interface saturated | Uma interface opera acima de 80% de utilização. | Alerta |
| Interface errors | Uma interface registra mais de 1 erro por segundo. | Alerta |
| Transceiver not detected | Um óptico deixa de ser detectado em uma porta que continua habilitada, por duas sondagens seguidas. | Alerta |
| Transceiver past its alarm threshold | A leitura de um óptico está além de um limite de alarme que o dispositivo informa, ou o dispositivo sinaliza perda de sinal ou falha do transmissor. | Alerta |
| Transceiver RX power dropping | Um óptico recebe pelo menos 2 dB a menos de luz do que no melhor dia dos últimos 30. | Alerta |

Quando o dispositivo faz walk de [tabelas SNMP](#tabelas-snmp) que declaram valores saudáveis, o pacote também adiciona um critério **Linha da tabela SNMP não íntegra** para cada tabela assim, com Row `*`: um incidente por linha para túneis, vizinhos de roteamento e os access points de um controlador ("IPsec Tunnels: row unhealthy", ou "Access Points: row unhealthy" para um access point que sumiu do seu controlador), e um alerta por linha para tabelas de hardware e rádios.

SNMP walk failing é um alerta, e não um incidente, de propósito: o dispositivo não está fora do ar, então acordar alguém às 2 da manhã por isso seria errado, mas o inventário dele parou de ser atualizado e alguém deveria corrigir as credenciais. Ele nunca dispara em um dispositivo só com ping, porque o critério não é avaliado quando não houve walk, nem em um dispositivo que não responde a nada, caso que cabe ao **Device unreachable**: ele também verifica **Dispositivo acessível (ICMP)**.

Ele também define o status do monitor como online quando corresponde. O alerta dele se resolve na primeira sondagem cujo walk dá certo.

Os outros alertas do pacote não alteram nenhum status, e um critério que não altera nenhum status não decide nenhum: o status vem dos critérios que o alteram, Device unreachable, Interface down e os incidentes das tabelas, e quando nenhum deles corresponde, o monitor fica no seu status padrão, online. Assim, um dispositivo que perdeu uma sondagem e voltou com uma porta acima de 80%, uma porta registrando erros, um óptico além do seu limite ou um ventilador com falha fica online nessa sondagem, com o alerta aberto. Antes ele ficava offline enquanto algum desses alertas continuasse correspondendo, com o incidente resolvido e a página de status vermelha: só o primeiro critério que correspondia decidia o status. Monitores criados antes a partir do pacote não precisam de nenhuma mudança para isso. Para manter **SNMP walk failing** em silêncio em um dispositivo que não responde a nada, adicione **Dispositivo acessível (ICMP)** como Verdadeiro a esse critério em um modelo ou monitor criado antes a partir do pacote, depois use **Sincronizar a partir do Modelo** nos monitores do modelo; os monitores de uma política de alertas seguem o modelo dela por conta própria.

Cada critério do pacote verifica algo próprio, então cada um abre o seu próprio alerta ou incidente, não importa o que mais corresponda na mesma sondagem: uma porta acima de 80% e uma porta registrando erros na mesma sondagem são **Interface saturated** e **Interface errors**, dois alertas, cada um resolvido quando o seu próprio problema some. Um critério que você adiciona e que verifica a mesma coisa que um dos do pacote com outro limite, como um nível crítico acima de 95% para **Interface saturated**, é um nível dele: o dispositivo ou a porta recebe um só alerta, do que vier primeiro dos dois na lista.

Os três critérios de transceptor geram um alerta por porta (`*`), e são alertas, e não incidentes, pelo mesmo motivo: um óptico apagado já derruba a sua interface, e o Interface down aciona o plantão por isso, enquanto estes dizem por quê, ou avisam antes de acontecer. 2 dB é cerca de um terço da luz perdida: bem além dos poucos décimos de dB que um enlace saudável oscila de um dia para o outro, e cedo o bastante para limpar um conector antes de o enlace perder a sua margem. Nenhum deles pode disparar em um dispositivo que não informa ópticos.

Depois de adicionar o pacote, escolha as severidades e as políticas de plantão de cada critério como de costume; os limites são editáveis como os de qualquer critério que você monte.

## Traps SNMP

A sondagem pega um problema na próxima sondagem; os traps o pegam em segundos. Cada sonda executa um receptor de traps SNMP que aceita traps e informs v1, v2c e v3 e os encaminha ao OneUptime. Ele confirma cada inform que aceita, para que o dispositivo pare de reenviá-lo.

```mermaid title="De um trap a um incidente"
flowchart TB
    Device["Dispositivo de rede"]
    Probe["Receptor de traps<br/>da sonda, UDP 162"]
    Match["O OneUptime associa o IP<br/>de origem a um dispositivo"]
    Monitors["Os monitores de dispositivo<br/>de rede do dispositivo"]
    Incident["Incidente ou alerta"]
    Device -->|"Trap"| Probe
    Probe -->|"Encaminhado"| Match
    Match --> Monitors
    Monitors -->|"Critério atendido"| Incident
```

### Habilitar o receptor de traps

O receptor vem ativado por padrão e escuta em UDP 162. Configure-o na sonda com variáveis de ambiente:

| Variável de ambiente | Descrição | Padrão |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Defina como `false` para desativar o receptor de traps. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | A porta UDP em que o receptor escuta. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Quantos traps ele encaminha por minuto antes de descartar o resto. | `300` |
| `PROBE_SNMP_ENGINE_ID` | O ID de motor SNMPv3 da sonda, em hexadecimal (de 5 a 32 octetos). Defina-o só para manter o ID de motor de um receptor que esta sonda substitui. | Derivado do ID da sonda |

O limite vale para todos os dispositivos juntos. Quando ele se esgota, os traps de um dispositivo que enviou menos de um décimo dele ainda passam, até outro tanto para todos esses dispositivos, de modo que um dispositivo barulhento não silencia os outros. A sonda descarta o resto e registra no log quantos, e qual endereço enviou mais. Ela não confirma um inform que descarta, então o dispositivo o envia de novo.

Com a rede do host, que toda configuração da página [Sondas personalizadas](/docs/probe/custom-probe) usa, a sonda recebe os traps no próprio endereço do host. Sem ela, publique a porta UDP para que os traps possam chegar até ela:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Fora do Docker, uma porta abaixo de 1024 exige privilégios elevados: execute a sonda com eles, ou defina `PROBE_SNMP_TRAP_RECEIVER_PORT` como uma porta acima de 1024 e envie para lá os traps dos seus dispositivos. Uma falha de bind é registrada em log e nunca afeta a sondagem. A página da sonda indica a porta que ela não consegue abrir, e a sonda tenta novamente a cada 30 segundos.

`probe-1`, a sonda que um OneUptime auto-hospedado executa com o Docker Compose, usa a própria rede do servidor e recebe os traps na porta 162 dele. Se outro programa do servidor ocupar essa porta, defina `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` no `config.env`, execute `npm start` e envie os traps dos seus dispositivos para a porta 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` desativa o receptor de traps dela.

Depois, aponte o destino de traps dos seus dispositivos para a sonda; no Cisco IOS, por exemplo:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### Traps e informs SNMPv3

Um trap SNMPv3 é assinado, e normalmente criptografado, com as chaves de um usuário, então uma sonda só o aceita de um usuário que ela conhece: as credenciais SNMPv3 dos dispositivos atribuídos a ela e o perfil de credenciais padrão de cada site do qual ela é a **Sonda padrão**. As credenciais SNMP próprias de cada dispositivo, o perfil de credenciais dele e o padrão do site dele contam, então um dispositivo sondado por v2c ainda pode enviar seus traps como o usuário SNMPv3 do site, e um dispositivo ainda não adicionado pode enviar seus traps como o do site dele. Nada é configurado na sonda:

1. Dê ao dispositivo, ao perfil de credenciais dele ou ao site dele o usuário SNMPv3 com o qual o dispositivo envia seus traps: nome de usuário, nível de segurança e os protocolos e frases secretas de autenticação e de privacidade (veja [Credenciais SNMP e perfis de credenciais](#credenciais-snmp-e-perfis-de-credenciais)).
2. Aponte os traps SNMPv3 do dispositivo para a sonda. No Cisco IOS, por exemplo:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

O OneUptime entrega a cada sonda os usuários SNMPv3 dela a cada trinta segundos, então uma credencial alterada, um perfil alterado ou um dispositivo movido para outra sonda vale em menos de um minuto, enquanto o receptor continua escutando. As credenciais continuam criptografadas em repouso, como na sondagem, e a sonda as guarda só na memória e nunca as registra.

Cada usuário vem com os endereços dos dispositivos que o carregam, e a sonda tenta primeiro os usuários dos dispositivos que têm o endereço de origem de um trap, depois os outros, no máximo 64 usuários de um mesmo nome por trap. Um dispositivo adicionado pelo nome DNS traz o endereço para o qual o nome dele resolve, consultado de novo a cada cinco minutos, então o usuário dele é tentado primeiro por mais dispositivos que compartilhem o nome de usuário dele, como acontece com um usuário comum a toda a frota com uma frase secreta por site.

**Quais chaves chegam a qual sonda.** Uma sonda recebe exatamente estes usuários SNMPv3, e nenhum outro:

| Credenciais | Entregues a |
| --- | --- |
| As credenciais SNMPv3 próprias de um dispositivo | A sonda à qual o dispositivo está atribuído. |
| O perfil de credenciais que um dispositivo indica | A sonda à qual o dispositivo está atribuído. |
| O perfil de credenciais padrão de um site | A sonda de cada dispositivo do site, e a própria **Sonda padrão** do site, mesmo antes de um dispositivo do site ser adicionado. |

Os outros perfis de credenciais de um projeto, o padrão de outro site e o padrão de um site que só herda a sonda de um site pai não chegam a nenhuma sonda. Os usuários de um projeto nunca chegam à sonda de outro projeto. Uma sonda global recebe os usuários de cada projeto que a usa, cada um com os projetos que o têm, e um trap assinado com um deles só é guardado em um projeto cujas próprias credenciais o assinaram: os dispositivos de um projeto nunca recebem os traps de outro projeto, qualquer que seja o endereço de onde enviam.

O receptor aceita os protocolos que a sondagem usa: autenticação MD5, SHA-1, SHA-256 e SHA-512, e privacidade DES, AES-128 e AES-256. Um trap precisa chegar com pelo menos a segurança para a qual o usuário dele está configurado: os traps de um usuário authPriv são recusados se chegarem sem autenticação ou sem criptografia.

**Traps, informs e o ID de motor da sonda.** Um trap é autenticado com o ID de motor SNMP do próprio dispositivo, então não há nada a configurar. Um inform é autenticado com o ID de motor da sonda, que a maioria dos dispositivos descobre sozinha. Alguns precisam que ele seja digitado: no Cisco IOS, informe `snmp-server engineID remote <probe-ip> <engine-id>` antes de criar o usuário. Abra **Monitores → Configurações → Sondas** e escolha a sonda: o cartão **Traps SNMP** dela mostra o ID de motor para copiar. O de uma sonda global está na coluna **ID de motor SNMPv3** da lista **Sondas globais** dessa mesma página, e na página **Registros** de cada dispositivo que a usa. Ele é derivado do ID da sonda, então continua o mesmo após reinicializações, atualizações e entre réplicas da sonda; defina `PROBE_SNMP_ENGINE_ID` para escolher outro.

Os informs são confirmados, tanto em v2c quanto em v3. Um inform reenviado porque a confirmação dele se perdeu é confirmado de novo e registrado uma única vez.

**A janela de tempo.** Como o `snmptrapd` do Net-SNMP, o receptor recusa um trap cujos boots e tempo do motor voltam mais de 150 segundos em relação ao último trap do dispositivo: uma cópia repetida ou atrasada, ou um dispositivo que reiniciou sem contar a reinicialização nos boots do motor. Um inform precisa estar a menos de 150 segundos do tempo da própria sonda.

**Os traps SNMPv3 recusados** nunca são encaminhados, e nada do que continham é guardado ou registrado: só de onde vieram, com qual usuário foram enviados e por quê. O cartão **Traps SNMP** da sonda lista os do último dia, como “12 traps SNMPv3 de 10.20.0.5 falharam: usuário desconhecido “san-monitor””, cada um com os dispositivos de onde veio, com links para as páginas deles, e o que mudar. O cartão só nomeia os dispositivos que você pode ler, então quem pode ler a sonda mas não os dispositivos dela vê cada recusa pelo endereço. As páginas **Visão geral** e **Registros** de um dispositivo dizem o mesmo dos traps que vieram do dispositivo: do nome do host dele, de um dos **Outros endereços** dele ou do endereço para o qual o nome DNS dele resolve, que o OneUptime consulta ao associar os traps aos dispositivos. Ali, um inform enviado a outro ID de motor mostra junto o ID de motor da sonda, para copiar. Um trap aceito desse endereço com esse usuário o apaga.

Uma sonda que executa várias réplicas tem um receptor de traps em cada uma, e cada uma vê só os traps que chegam até ela. O cartão mostra todos juntos: as recusas de cada réplica, contadas entre todas, quando alguma delas aceitou um trap pela última vez e por que uma não consegue escutar, se alguma não consegue. Uma réplica que para de informar, como um pod que foi substituído, sai em até dois minutos.

Uma sonda global atende muitos projetos, então não tem esse cartão. O que ela recusa é dividido por projeto à medida que chega, e cada projeto vê só as recusas dos endereços dos próprios dispositivos, digitados ou resolvidos a partir dos nomes DNS deles, nas páginas desses dispositivos. Uma recusa de um endereço que nenhum dispositivo da sonda tem, ou que dispositivos de mais de um projeto têm, seja como for que cada um o tenha, não é mostrada a nenhum projeto: um nome DNS que resolve para um endereço que o dispositivo de outro projeto tem não mostra a recusa a nenhum dos dois. Um trap enviado com um nome de usuário que o seu projeto não tem aparece como usuário desconhecido, seja o que for que a sonda tenha encontrado além disso, porque é isso que o seu projeto mudaria.

| Motivo | O que mudar |
| --- | --- |
| Usuário desconhecido | Nenhum dispositivo da sonda tem um usuário SNMPv3 com esse nome. Adicione-o às credenciais do dispositivo, ao perfil de credenciais dele ou ao padrão do site dele, ou corrija o nome no dispositivo. |
| Frase secreta ou protocolo de autenticação incorretos | Deixe a frase secreta e o protocolo de autenticação do dispositivo iguais aos que o OneUptime tem para esse usuário. |
| Frase secreta ou protocolo de privacidade incorretos | Deixe a frase secreta e o protocolo de privacidade do dispositivo iguais aos que o OneUptime tem para esse usuário. |
| Fora da janela de tempo | O relógio do motor do dispositivo voltou atrás. Os traps dele voltam a ser aceitos assim que ele contar uma reinicialização nos boots do motor. |
| Enviado a outro ID de motor | Um inform foi enviado a outro ID de motor que não o da sonda. Dê ao dispositivo o ID de motor da sonda. |
| Menos segurança do que a configurada para o usuário | Ajuste o nível de segurança dos traps do dispositivo para o que o OneUptime tem para o usuário. |

No histórico de traps, um trap SNMPv3 diz o que chegou, ao lado do OID e dos varbinds dele: a versão 3, o usuário com o qual foi autenticado, se também estava criptografado e o ID de motor do dispositivo que o enviou.

### Como os traps são associados aos monitores

Os traps são associados pelo inventário de dispositivos:

1. Um trap chega ao receptor de uma sonda, que espera até um segundo por outros e os encaminha juntos ao OneUptime, na ordem em que os recebeu.
2. O OneUptime procura os dispositivos de rede atribuídos a essa sonda cujo nome do host, ou um dos **Outros endereços**, é o endereço IP de origem do trap, ou cujo nome DNS resolve para ele.
3. O trap é registrado no histórico de traps do dispositivo, e cada monitor de dispositivo de rede de um dispositivo correspondente o avalia contra os seus critérios, normalmente um filtro **Trap SNMP recebido (OID do trap)**. Em um servidor auto-hospedado com a ingestão de telemetria desligada (`DISABLE_TELEMETRY_INGESTION=true`), os traps não são registrados, mas os monitores continuam avaliando-os e abrindo incidentes e alertas. O registro de um trap passa pelos [filtros de descarte e regras de mascaramento](/docs/telemetry/drop-filters-and-scrub-rules) do projeto e pelos seus [pipelines de registros](/docs/telemetry/log-pipelines) como qualquer outro; os monitores avaliam o próprio trap, também quando o registro dele é descartado.

A associação é feita pelo endereço, não pelas credenciais, então um dispositivo só com ping também pode receber traps v1 e v2c: um dispositivo para o qual você não tem credenciais de leitura ainda pode enviá-los. Um trap SNMPv3 também precisa do usuário com o qual está assinado (veja [Traps e informs SNMPv3](#traps-e-informs-snmpv3)), e depois é associado pelo endereço também, e por quem o assinou quando dispositivos compartilham o endereço. Registre o dispositivo com o endereço de onde ele envia traps, ou adicione esse endereço aos **Outros endereços** dele na página **Configurações**. Os traps genéricos SNMPv1 (coldStart, linkDown, linkUp e assim por diante) são convertidos nos OIDs de notificação SNMPv2 padrão, então o linkDown corresponde ao OID de trap `1.3.6.1.6.3.1.1.5.3` qualquer que seja a versão do SNMP.

Um dispositivo adicionado pelo nome DNS é associado pelo endereço em que a sonda dele o sondou pela última vez e pelo endereço para o qual o nome dele resolve, que o OneUptime consulta com o resolvedor do próprio servidor quando nenhum dispositivo tem o endereço do trap como nome do host nem entre os **Outros endereços** dele. Ele consulta os nomes de uma sonda dois de cada vez, então o resto do servidor nunca espera por eles. Cada resposta é guardada por cinco minutos e depois consultada de novo em segundo plano enquanto ainda vale, e enquanto o DNS não responde, a última resposta continua valendo por até um dia. Um nome que não recebe resposta é perguntado de novo depois de trinta segundos. Um trap que pode ser de um dispositivo cujo nome ainda não teve resposta espera por ela por até dez minutos, e os traps seguintes do mesmo endereço esperam atrás dele, então são avaliados em ordem. As mensagens de syslog e os registros de fluxo que a sonda encaminha são associados da mesma forma, mas esperam no máximo cinco segundos; os nomes sem resposta até lá continuam sendo resolvidos para os que vêm depois.

**Dispositivos que enviam de um mesmo endereço.** Alguns dispositivos enviam seus traps de um endereço que compartilham: blades a partir do endereço de gerenciamento do chassi, membros de um cluster a partir de um endereço virtual, dispositivos atrás de um NAT. Um trap v1 ou v2c não traz nada além desse endereço, e vai para cada dispositivo que o tem, então um monitor de cada um pode abrir um incidente. Um trap SNMPv3 é assinado, e vai para o dispositivo de onde veio. Dos dispositivos que têm o endereço dele, vai só para os de um projeto cujas credenciais o assinaram, depois para aquele cujas sondagens leem o ID de motor de onde ele foi enviado, depois para aquele que carrega as credenciais que o assinaram. A **Visão geral** de um dispositivo mostra o próprio **ID de motor SNMPv3** dele assim que uma sondagem o lê, seja qual for a versão do SNMP com que o dispositivo é sondado: uma sondagem SNMPv3 o obtém do agente do dispositivo, e uma sondagem v1 ou v2c pede ao agente o `snmpEngineID` dele pela community do dispositivo ou, quando a visão SNMP da community o deixa de fora, pela descoberta de motor do SNMPv3 no endereço do dispositivo, que não precisa de credenciais. Só a própria sondagem de um dispositivo o define, nunca um trap. Então dê a cada dispositivo o próprio usuário SNMPv3, ou deixe as sondagens dele lerem o ID de motor dele: dispositivos que compartilham o usuário padrão de um site são diferenciados assim que todos menos um foram sondados. Um trap que nada diferencia vai para cada dispositivo que tem o endereço, como um trap v2c.

**Um dispositivo ainda não adicionado.** Um trap de um endereço que não é de nenhum dispositivo é guardado como vindo de uma origem desconhecida, e a página **Eventos** da rede lista o endereço em **Enviando syslog ou traps SNMP, ainda não é um dispositivo**, seja o trap um evento ou um trap próprio de um fabricante que só está em Registros. **Adicionar como dispositivo**, ali ou no evento dele, abre o formulário com o endereço e a sonda já preenchidos. Na sonda própria de um projeto, cada um desses traps é guardado. Em uma sonda global, só é guardado um trap SNMPv3 assinado com as credenciais de um projeto, nesse projeto, enquanto ele tiver um dispositivo na sonda ou um site do qual ela é a sonda padrão: um trap v1, v2c ou não autenticado pode ser de qualquer um, e não é guardado em lugar nenhum. Um trap assinado com o perfil de credenciais padrão de um site também preenche esse site, então o novo dispositivo é sondado pela sonda padrão do site com esse perfil, como os vizinhos dele.

#### Exemplo: abrir um incidente com linkDown

- **Tipo de filtro**: Trap SNMP recebido (OID do trap)
- **Condição do filtro**: Igual a
- **Valor**: `1.3.6.1.6.3.1.1.5.3`

O filtro também oferece Contém, Começa com e Termina com, então um único critério pode pegar uma família de traps enterprise pelo prefixo do OID.

#### Exemplo: diferenciar eventos que compartilham um OID de trap

Alguns fabricantes enviam todo evento como o mesmo trap e colocam o evento em um varbind de texto: toda notificação de um Sophos Firewall é `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) com a mensagem em `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Combine os dois em um critério:

- **Trap SNMP recebido (OID do trap)**: Igual a `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Valor do varbind do trap SNMP**: OID do varbind `1.3.6.1.4.1.2604.5.1.8.1.2`, Contém `IPSec`

Um filtro negativo (Não contém, Diferente de, Está vazio) só é atendido quando nenhum varbind no escopo corresponde à sua forma positiva. Deixe o OID do varbind vazio para buscar em todos os varbinds que o trap carrega.

## Variáveis de modelo para alertas

Os modelos de incidente e de alerta de um monitor de dispositivo de rede podem usar estas variáveis:

| Variável | Descrição |
| --- | --- |
| `{{isOnline}}` | Se o dispositivo está acessível por ping ou SNMP (true ou false) |
| `{{responseTimeInMs}}` | O tempo do walk SNMP em milissegundos |
| `{{failureCause}}` | A mensagem de erro quando o walk SNMP falhou |
| `{{isTimeout}}` | Se o walk SNMP excedeu o tempo limite (true ou false) |
| `{{oidResponses}}` | As respostas dos OIDs, como array |
| `{{OID_NAME}}` | O valor de um OID, pelo nome: `{{sysUpTime}}` |
| `{{sysName}}` | O nome do dispositivo do grupo de sistema SNMP |
| `{{sysDescr}}` | A descrição do dispositivo do grupo de sistema SNMP |
| `{{sysObjectId}}` | O OID enterprise do fabricante (a impressão digital do dispositivo) |
| `{{sysLocation}}` | A localização do dispositivo do grupo de sistema SNMP |
| `{{downInterfaces}}` | As interfaces ativas administrativamente, mas fora do ar operacionalmente, cada uma com `name`, `alias` e `interfaceIndex` |
| `{{interfacesTotal}}` | Quantas interfaces passaram por walk |
| `{{interfacesUp}}` | As interfaces ativas administrativa e operacionalmente |
| `{{interfacesDown}}` | As interfaces ativas administrativamente, mas fora do ar operacionalmente |
| `{{interfaceWalkFailure}}` | A mensagem de erro quando o walk das interfaces falhou |
| `{{trapOid}}` | O OID do trap, nas verificações que um trap disparou |
| `{{trapSourceIp}}` | O endereço de onde o trap veio, nas verificações que um trap disparou |
| `{{trapVarbinds}}` | Os varbinds que o trap carregava, cada um com `oid` e `value` |
| `{{trapInterface}}` | A interface de que uma trap trata: o nome que ela traz, ou o que a leitura do dispositivo registrou para o seu índice |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Em um alarme RMON (um alarme de port-monitor do MDS), o contador que ultrapassou o limite, e `rising` ou `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Em um alarme RMON, o valor do contador e o limite ultrapassado |
| `{{tables.<key>.rowCount}}` | As linhas que passaram por walk em uma [tabela SNMP](#tabelas-snmp), pela chave dela: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | As linhas com status fora dos valores saudáveis delas, cada uma com `name`, `index` e `values.<column>` |
| `{{tables.<key>.rows}}` | Cada linha (até 50), cada uma com `name`, `index` e `values.<column>`, com os nomes das colunas em minúsculas e os espaços como `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | Em um alerta por linha (Row `*`), a tabela e a linha de que ele trata |

`{{isOnline}}` é preenchida a cada sondagem. Todas as outras variáveis vêm do walk SNMP, então em uma sondagem só com ping todas ficam vazias: escreva modelos que comecem com `{{isOnline}}` e o nome do dispositivo se o escopo de uma política puder incluir dispositivos sem credenciais. As variáveis de interface e de sistema também precisam do walk das interfaces ativado, e as variáveis de trap só são definidas quando um trap disparou a verificação. Um título de incidente como este:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

vira "Gi0/1 on core-switch-01 is down". [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating) explica os modelos de forma geral.

## Topologia da rede

**Rede → Topologia → Topologia do dispositivo** é um mapa ao vivo da sua rede, construído a partir dos vizinhos LLDP que os walks de interfaces coletam, com o CDP acrescentado em parques Cisco. Os dispositivos gerenciados são preenchidos e os pares LLDP não gerenciados são vazados; a cor de um nó é o status do dispositivo dele, e clicar em um dispositivo gerenciado o abre.

Para o mapa se preencher:

- Dê credenciais SNMP aos dispositivos. As tabelas de vizinhos vêm do walk, então um dispositivo só com ping aparece no mapa, mas não informa vizinhos próprios.
- Mantenha **Walk Interfaces** ativado nas configurações de sondagem dos dispositivos: as tabelas de vizinhos passam por walk junto com as interfaces.
- Ative o LLDP, ou o CDP nos dispositivos Cisco, nos próprios dispositivos.
- Em uma rede Meraki, conecte o painel. Uma [conexão Meraki](/docs/monitor/network-traffic#cisco-meraki-sem-netflow) desenha os cabos que o Meraki conhece, incluindo os de um MX que só responde a ping.

Clique em um par não gerenciado e **Adicionar ao monitoramento** o registra como dispositivo consultado pela sonda. Ele assume a sonda em que os vizinhos dele concordam, então recebe ping desde a primeira sondagem, e você pode adicionar credenciais depois se ele tiver SNMP.

### Formas e ícones das funções de dispositivo

Cada função de dispositivo tem uma forma e pode ter um ícone desenhado dentro dela, ambos definidos em **Rede → Configurações → Funções de dispositivo**. A forma diz onde um dispositivo fica na rede e o ícone diz o que ele é, então funções que compartilham uma forma, como uma impressora, um quiosque e um caixa, se distinguem num relance.

Escolha um ícone entre os 29 que o OneUptime desenha: **No mapa** mostra a função como o mapa vai desenhá-la, e **Remover ícone** deixa a função apenas com a sua forma. Uma função nova começa com o ícone que o seu nome sugere, então "Lobby Kiosk" começa com o quiosque. As funções integradas vêm com ícones, e as funções criadas antes dos ícones receberam o que o seu nome sugere, quando sugere um.

O mapa desenha o ícone assim que você aproxima o bastante para ler os nomes, no lugar da contagem de interfaces, que continua na dica e no painel. O ícone também aparece na legenda, na exportação em PDF, na lista de dispositivos e nas páginas de cada dispositivo. Os ícones são desenhados pelo OneUptime, não enviados, então assumem a cor do status do dispositivo, continuam nítidos em qualquer zoom e são impressos como são mostrados.

Pela API, o campo `topologyIcon` de uma função aceita uma destas chaves: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` e `door-access`. Maiúsculas e minúsculas não importam, um valor vazio remove o ícone e qualquer outro valor é recusado.

### Dispositivos descobertos

**Rede → Topologia → Dispositivos descobertos** lista todos os dispositivos que seus switches, roteadores e controladores de rede viram, monitorados ou não. Ela abre em **Não monitorado**, os dispositivos sobre os quais ainda falta decidir; **Monitorado**, **Oculto no mapa** e **Todos** mostram os demais. O botão **Dispositivos descobertos** do mapa a abre e diz quantos dispositivos não são monitorados; no mapa de um site, ele abre a lista desse site. O **Nome** de um dispositivo é a classificação que você deu a ele com **Editar classificação**, senão o nome do host, o endereço IP ou o endereço MAC dele, nunca o fabricante. Ao lado ficam **Endereço IP**, **Endereço MAC**, **Fornecedor**, **Visto em** (o switch, a porta dele e a VLAN), **Visto pela última vez** e **Estado**: **Monitorado**, com um link para o dispositivo, **Somente descoberto**, **Oculto no mapa** ou **Não visto recentemente**. A busca encontra um dispositivo pelo nome, endereço IP, fornecedor ou endereço MAC, com ou sem separadores. **Visto pela última vez** diz quando um dispositivo esteve lá pela última vez.

Selecione dispositivos, ou todos os que correspondem à busca, e então:

- **Adicionar ao monitoramento** os importa como os hosts de uma varredura são importados (veja [Importar o que uma varredura encontrou](#importar-o-que-uma-varredura-encontrou)), com as mesmas escolhas: com que frequência são verificados e se cada um recebe um monitor de um modelo de monitor. Uma **Função do dispositivo** diz o que eles são, e um **Perfil de credenciais SNMP** os consulta; sem perfil, um dispositivo recebe ping e é consultado com o perfil padrão do site dele quando o site tem um. Cada dispositivo entra no site em que foi visto, mantém o endereço MAC com que foi visto e é consultado pela sonda do switch que o viu. Um dispositivo já adicionado que ainda não tem monitor recebe um do modelo que você escolher, e nada mais muda nele: a janela cita à parte os dispositivos novos e os que recebem um monitor, e abre em **Um monitor para cada dispositivo** quando todos os dispositivos selecionados já foram adicionados. Um dispositivo que já tem um monitor fica de fora, assim como um dispositivo que ainda não tem endereço IP, até que a tabela ARP de um roteador ou um controlador de rede informe um: a janela cita os dois, com o motivo. Nada é adicionado duas vezes: um dispositivo cujo endereço MAC já pertence a um dispositivo do projeto, ou cujo endereço IP já pertence a um dispositivo do site dele, mostra **Já adicionado**. A importação roda no servidor, então você pode fechar a janela: a lista mostra a importação até ela terminar.
- **Ocultar do mapa** os tira do mapa de topologia para todos no projeto, depois que você confirma. Nada é excluído, e um dispositivo monitorado nunca é ocultado: o mapa o desenha como o dispositivo que ele é, e o monitoramento dele não muda. **Mostrar no mapa** os traz de volta, e **Mostrá-los**, ao lado da contagem de nós ocultos do mapa, mostra de novo de uma só vez todos os nós ocultos do projeto.

Os botões de uma linha fazem o mesmo para um único dispositivo. No mapa, o endereço IP de um nó aparece sob o nome dele, e a busca também encontra um nó pelo endereço IP ou pelo endereço MAC, do jeito que um switch o tenha escrito. Clique em um dispositivo descoberto no mapa e o painel dele oferece **Adicionar ao monitoramento**, que o adiciona da mesma forma, além de **Ocultar do mapa**.

Um dispositivo não visto há 30 dias é removido da lista e do mapa, a menos que esteja monitorado, classificado ou tenha sido adicionado ou alterado por alguém. A linha abaixo da lista diz por quanto tempo os dispositivos ficam; Proprietários do projeto e Administradores do projeto mudam isso em **Mais configurações → Dispositivos não vistos → Remover após**: 7, 14, 30, 60, 90, 180 ou 365 dias, ou **Nunca**. A lista é verificada a cada hora, e nada que um switch ou controlador viu é removido enquanto ele não relatar nada. Um dispositivo removido que é visto de novo volta como um novo, mostrado no mapa mesmo que antes estivesse oculto. Dispositivos removidos ficam no banco de dados por 30 dias e depois são excluídos de vez, em todas as instalações, inclusive nas auto-hospedadas.

### Escolher o layout com que o mapa abre

**Map options → Arrange the map** organiza o mapa como **Automático**, **By network layer**, **Concentric**, **Hub and spoke** ou **Parent and child**. O mapa abre no layout marcado como **Padrão**: **Automático** para todos os dispositivos e **By network layer** para um site, a menos que o seu projeto tenha escolhido um layout para todos. Qualquer pessoa pode trocar de layout enquanto olha o mapa; na próxima vez, ele abre de novo no padrão.

Proprietários do projeto e Administradores do projeto escolhem o padrão: mude para um layout e selecione **Make default for everyone**. A partir daí, toda visão do mapa de dispositivos abre nele: **Topologia do dispositivo**, um site no **Mapa** e a aba **Rede** de **Topologia**. No layout padrão, **Clear default** devolve cada mapa ao seu próprio padrão. As posições arrastadas são salvas para cada layout no seu navegador, então o mapa abre com o arranjo que você fez nesse layout.

### Orientar-se em uma rede grande

No layout **Parent and child**, um dispositivo com seis ou mais dispositivos que não têm nada abaixo deles os desenha em uma grade compacta abaixo dele em vez de uma longa fileira, ligados por linhas em ângulo reto que não cruzam nenhum dispositivo nem seu nome. O layout escolhe o formato de grade que mostra o mapa inteiro na tela no maior tamanho.

Um dispositivo com algo abaixo dele tem um botão `−` sob o nome: selecione-o para recolher o ramo ao dispositivo e ao número de dispositivos que ele contém, como `+24`, e selecione o número para expandi-lo novamente. **Recolher todos os ramos** e **Expandir todos os ramos**, ao lado dos botões de zoom, reduzem o mapa ao seu contorno e o abrem de novo. Seu navegador lembra os ramos recolhidos de cada site.

Para ver um ramo sozinho, clique no dispositivo dele e selecione **Mostrar apenas este ramo**. O mapa mostra esse dispositivo e tudo abaixo dele, com o caminho desde o topo da rede no alto do mapa: selecione uma etapa para ampliar a visão ao ramo desse dispositivo, ou **Mostrar o mapa inteiro** para ver tudo de novo.

A pesquisa leva o mapa aos dispositivos que encontra. As setas ao lado do número de correspondências, ou Enter na caixa de pesquisa, vão a cada correspondência por vez e a marcam com um anel. No layout **Parent and child**, o caminho desde o topo da rede até cada correspondência fica destacado, e uma correspondência em um ramo recolhido também é contada, com um botão que abre os ramos em que ela está.

Depois que você arrasta dispositivos, um seletor no topo do mapa alterna entre **Layout personalizado · 2 movidos** e **Layout original**: o layout original é o mapa como o OneUptime o organiza, e seu layout personalizado é mantido até você voltar a ele. **Reset layout** o descarta.

### Exportar o mapa em PDF

**Exportar PDF**, no topo do mapa, baixa o mapa que você está vendo como um PDF que você pode anexar a uma avaliação, a uma solicitação de mudança ou a uma revisão de incidente, ou ler offline. Toda visão do mapa de dispositivos tem essa opção: **Topologia do dispositivo**, um site no **Mapa** e a aba **Rede** de **Topologia**.

O PDF traz:

- O mapa inteiro, não só a parte na tela, desenhado em vetores para continuar nítido em qualquer zoom. Cada dispositivo tem o seu nome, a forma do seu tipo com o ícone da sua função dentro, e a cor do seu status (Up, Down ou Unknown). Cada enlace é desenhado no seu estado, e os dispositivos sem enlaces são agrupados em **Not linked to anything**.
- A sua visão dele: o layout que você escolheu, os dispositivos que você arrastou e os seus filtros — tipos de nó ocultos, a VLAN dos endpoints, um filtro de saúde ou uma busca, que esmaece os dispositivos que não correspondem. O cabeçalho diz quais filtros estavam ativos.
- A legenda, e um cabeçalho com o projeto, o site e a hora da exportação.
- Duas tabelas: cada dispositivo (tipo, classe, status, fabricante e modelo, endereço, interfaces e número de enlaces), e cada conexão (a porta em cada ponta, o estado, a utilização e como ela foi encontrada).

Um site pequeno cabe em uma página A4. Uma rede maior ganha uma primeira página maior, para que os nomes dos dispositivos continuem legíveis quando você aproxima, e as tabelas seguem em páginas A4. O PDF é sempre claro, seja qual for o seu tema, e é gerado no seu navegador a partir do mapa na tela. O texto dele é em inglês: nomes em escritas que a fonte embutida dele não consegue desenhar, como chinês, japonês ou cirílico, são substituídos, e o PDF avisa.

### Ping e traceroute a partir do mapa

Clicar em um dispositivo gerenciado no mapa abre o painel dele, e a seção **Conectividade** do painel responde às duas perguntas que costumam vir depois de "está ativo?": como ele tem estado, e se consigo alcançá-lo agora.

- **Round-trip time, past hour** é um pequeno gráfico do tempo de ida e volta do ping do dispositivo a partir das próprias sondagens dele, com os valores atual, médio e máximo embaixo e a pior perda de pacotes da hora ao lado. **Abrir métricas** abre a página **Métricas** do dispositivo. Um dispositivo que não recebeu ping na última hora mostra **No ping data in the last hour.**
- **Ping** envia cinco requisições de eco ICMP ao dispositivo e informa se ele respondeu, o tempo de ida e volta mínimo, médio e máximo, o jitter e a perda de pacotes. Um dispositivo que responde a algumas delas é informado como acessível, com perda de pacotes.
- **Traceroute** informa o caminho da sonda até o dispositivo salto a salto — o número do salto, o host que respondeu e o tempo de ida e volta dele —, com os saltos sem resposta marcados como `* * *` e, quando a rota não chegou ao dispositivo, o salto em que ela se interrompeu.

Os dois partem da sonda atribuída ao dispositivo, não do servidor do OneUptime, então a resposta é a visão de onde o dispositivo é realmente monitorado. A sonda pega a requisição em cerca de dez segundos e o resultado aparece assim que ela responde. Se a sonda não responder em dois minutos, o painel avisa e sugere verificar se a sonda está online e roda uma versão compatível com diagnósticos. Um dispositivo sem sonda mostra, no lugar dos botões, uma nota que aponta para a página **Configurações** dele. Executar um diagnóstico exige a permissão **Create Network Device Diagnostic**, que os Membros do projeto têm; sem ela os botões ficam ocultos, mas o gráfico de ida e volta continua aparecendo.

Os resultados são mantidos por dois dias e depois excluídos. As mesmas ferramentas estão na visão geral do dispositivo, no cartão **Conectividade**, logo abaixo do status dele e dos incidentes e alertas abertos, para quando você chega ao dispositivo em vez de ao mapa. **Ping** e **Traceroute** ficam no cabeçalho do cartão e, ao lado do gráfico de ida e volta, **Última verificação** mostra o último ping ou traceroute do dispositivo na última hora, seu ou de um colega: há quanto tempo rodou, quem o executou e o que encontrou. Uma verificação que ainda espera a sua sonda é retomada quando a página abre, e o resultado aparece assim que a sonda responde. Sem a permissão, os botões ficam ocultos, mas a última verificação continua aparecendo.

### Dispositivos só com ping e a porta do switch deles

Um caixa, um telefone, um quiosque ou uma câmera não falam LLDP nem CDP, então nada do que informam pode posicioná-los no mapa. O switch deles sabe, porém: todo switch que passa por walk informa a sua tabela de encaminhamento, qual MAC aprendeu em qual porta, e o mapa usa isso para desenhar o cabo do dispositivo, do switch até o nó do próprio dispositivo, com a porta e a VLAN em que ele foi aprendido. O enlace é calculado a partir do walk mais recente sempre que o mapa carrega, então quando o dispositivo muda para outra porta ou outro switch, o mapa acompanha na próxima sondagem.

Para isso, o mapa precisa saber qual MAC aprendido é o do dispositivo. Há duas formas, e raramente você precisa de alguma delas à mão:

- A partir de uma tabela ARP: quando um roteador do site, ou qualquer dispositivo que passa por walk e cujo walk retorna uma tabela ARP, tem **Collect Connected Endpoints** ativado, a tabela associa cada endereço a um MAC, e um dispositivo registrado cujo nome do host é esse endereço tem o seu **Endereço MAC** preenchido. Um MAC aprendido assim é corrigido quando um walk posterior associa o endereço a outro MAC; um MAC que você digitou nunca é tocado. Os dispositivos registrados por endereço IP, como a descoberta os importa, não precisam de mais nada.
- Digitando-o: defina o **Endereço MAC** no dispositivo, na página **Configurações** dele ou no cartão da visão geral, quando o nome do host dele é um nome DNS ou nenhum roteador do site passa por walk. Qualquer uma das grafias usuais é aceita.

O switch do qual o dispositivo depende também precisa de **Collect Connected Endpoints** ativado: é de lá que vem a porta. Os endereços são associados dentro do site do dispositivo, já que toda filial tem um `10.0.0.5`; um MAC corresponde seja qual for o site.

Uma [conexão Meraki](/docs/monitor/network-traffic#cisco-meraki-sem-netflow) faz tudo isso sem nada para ativar. A lista de clientes do Meraki diz em qual switch e porta cada cliente está, então um dispositivo é posicionado assim que esse switch é um dispositivo de rede aqui, no mesmo site. A lista também dá ao dispositivo seu endereço MAC, e o nome que o Meraki dá a um cliente é o nome do dispositivo em **Dispositivos descobertos** e no mapa, a menos que você lhe dê uma classificação própria. Ela é lida a cada duas horas, então um dispositivo novo pode levar esse tempo para aparecer. Enquanto o Meraki informa um cliente, a porta dele prevalece sobre uma tabela de encaminhamento lida por varredura, porque o Meraki distingue uma porta de acesso de um uplink. Um cliente Wi-Fi só é posicionado no ponto de acesso quando é um dispositivo daqui: os telefones de uma rede de convidados ficam fora do mapa.

A visão geral do dispositivo tem um cartão **Conectado a** que indica o switch, a porta e a VLAN. Um switch, roteador ou firewall que informa seus vizinhos por LLDP ou CDP os lista ali no lugar: a própria porta, o vizinho (um link quando é um dispositivo daqui) e a porta na outra ponta, com **Abrir o mapa** ao lado. No mapa, o painel do dispositivo mostra o mesmo em **Conectado a**, e o painel do enlace diz que ele foi aprendido da tabela de encaminhamento do switch. A visão Parent-Child desenha o dispositivo abaixo do switch dele. Um enlace que você desenhou à mão em **Links do dispositivo** para o mesmo par se funde com o aprendido em vez de duplicá-lo: a porta aprendida substitui uma digitada errado, e um pai que você definiu no enlace desenhado à mão é mantido.

![Visão de topologia Parent-Child desenhando um caixa só com ping abaixo do seu switch por um enlace aprendido](/docs/static/images/NetworkTopologyLearnedLink.png)

![O painel do enlace explicando que o switch aprendeu o endereço MAC do dispositivo na porta Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![O cartão Connected to na visão geral de um dispositivo indicando o switch, a porta e a VLAN](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Boas práticas

- **Registre tudo, adicione credenciais onde puder.** Um dispositivo sem credenciais SNMP ainda tem um status, um site e um lugar no mapa, então não deixe nada de fora enquanto procura uma community string.
- **Defina padrões de monitoramento nos seus sites.** Uma sonda padrão e um perfil de credenciais padrão por site permitem adicionar um dispositivo novo só com o endereço, e trocar as credenciais de um site inteiro é uma única edição.
- **Prefira perfis de credenciais a credenciais por dispositivo, e SNMPv3 a v2c.** Trocar uma community string passa a mexer em um perfil em vez de centenas de dispositivos, e o v3 acrescenta autenticação e criptografia.
- **Descubra e depois importe.** Uma varredura de descoberta é mais rápida e menos sujeita a erros do que adicionar dispositivos à mão, e tudo o que ela encontra é consultado desde o momento em que é importado.
- **Escreva os alertas de uma frota como uma política.** Uma política cobre os dispositivos que você está prestes a descobrir além dos que você já tem; monitores montados à mão cobrem só os que você tinha.
- **Registre os dispositivos pelo endereço de onde enviam traps**, ou liste esse endereço em **Outros endereços**: os traps são associados pelo IP de origem.
- **Mantenha o walk das interfaces ativado em switches e roteadores, e ative Collect Connected Endpoints nos switches e no roteador de cada site.** O walk das interfaces alimenta os alertas de interface, a utilização e o mapa; os walks de endpoints colocam cada dispositivo só com ping na porta em que ele está conectado.
- **Reserve a substituição por monitor vinculado para equipamentos que nenhuma sonda alcança.** Ela desativa a sondagem, e com ela as interfaces, o inventário e as métricas do próprio dispositivo.

## Solução de problemas

:::details Um dispositivo fica Pendente
Um dispositivo mostra **Pendente** enquanto nada informou nada sobre ele ainda. Leia o qualificador ao lado do status:

- **Consulta desativada**: ative de novo **Polling Enabled**. Nada consulta o dispositivo até você fazer isso.
- **Nenhuma sonda**: atribua uma sonda. Nada consulta o dispositivo até você fazer isso.
- **Sem monitor**: o dispositivo está com a [substituição por monitor vinculado](#a-substituição-por-monitor-vinculado) sem nada vinculado. Vincule um monitor, ou use **Switch to Probe Polling** para que a sonda dele envie ping a ele.
- Nenhum qualificador: o dispositivo tem uma sonda e aguarda a primeira sondagem. Em uma frota grande, uma sonda distribui um número limitado de dispositivos por ciclo, então a primeira sondagem pode demorar mais que o intervalo do dispositivo.

Um dispositivo que só recebe ping também continua como Pendente quando sua sonda não consegue enviar pings e o dispositivo também não responde na porta TCP `80`. A página da sonda diz em **Autoverificações** se ela consegue e, se não, por quê.

Se um dispositivo só com ping fica Pendente por horas enquanto os dispositivos com credenciais na mesma sonda estão bem, verifique a versão dessa sonda. Uma sonda anterior à sondagem com ping primeiro não consegue enviar ping a um dispositivo, e entregar a ela um dispositivo sem credenciais a faria fazer o walk com uma community padrão e informar um dispositivo saudável como Down. Por isso, o servidor retém os dispositivos só com ping de uma sonda antiga e registra um aviso por lote com o nome da sonda e quantos dispositivos ele reteve. Esses dispositivos ficam Pendentes, visivelmente aguardando e nunca Down por engano, até a sonda ser atualizada; aí eles informam no ciclo seguinte sem mais nada a fazer.
:::

:::details Um dispositivo está Up, mas marcado "SNMP failing"
O dispositivo responde ao ping e o walk SNMP dele não. Em ordem de probabilidade:

- As credenciais estão erradas ou foram trocadas. Confira a [cadeia de credenciais](#credenciais-snmp-e-perfis-de-credenciais): as credenciais do próprio dispositivo prevalecem sobre o perfil dele, que prevalece sobre o do site dele.
- O SNMP não está habilitado no dispositivo, ou o agente parou.
- Uma ACL ou um firewall bloqueia UDP 161 a partir da sonda.
- No v3, o nome de usuário, o protocolo ou a chave de autenticação, o protocolo ou a chave de privacidade, ou o nível de segurança não correspondem ao dispositivo.

Enquanto isso, o dispositivo mantém as últimas interfaces e o último inventário: eles estão congelados, não apagados, que é exatamente o que a marcação diz.
:::

:::details A coluna Interfaces mostra "No SNMP"
O dispositivo foi consultado e nenhum walk foi tentado, porque nenhuma credencial utilizável foi encontrada em nenhum ponto da cadeia dele. Adicione credenciais no dispositivo, aponte-o para um perfil de credenciais ou defina um perfil padrão no site dele. É um estado normal para um telefone, uma câmera ou uma PDU: nem todo dispositivo precisa passar por walk.
:::

:::details As interfaces não aparecem em um dispositivo com credenciais
- Confira se **Walk Interfaces** está ativado nas configurações de sondagem do dispositivo.
- Confira a variável de modelo `{{interfaceWalkFailure}}` e os logs do monitor: o dispositivo pode restringir a subárvore IF-MIB para as suas credenciais.
:::

:::details Um dispositivo só com ping não aparece ligado ao seu switch
O mapa desenha o cabo de um dispositivo só com ping a partir da tabela de encaminhamento do switch dele, e para isso três coisas precisam bater:

- O switch coleta endpoints: **Collect Connected Endpoints** ativado nas configurações de sondagem dele, com credenciais que deixem o walk funcionar. A visão geral do dispositivo mostra um cartão **Conectado a** assim que um switch o aprende.
- O MAC do dispositivo é conhecido: o **Endereço MAC** dele está definido, ou um roteador do site coleta endpoints e o nome do host do dispositivo é o endereço que a tabela ARP desse roteador associa. Um dispositivo registrado por nome DNS sem MAC não pode ser associado, então digite o MAC.
- O mesmo site: um endereço só é associado a um dispositivo no mesmo site do switch que o aprendeu. Um dispositivo sem site só é associado pelo endereço quando esse switch também não tem site; se o switch está em um site, coloque o dispositivo no mesmo. Um MAC corresponde seja qual for o site.

O painel do dispositivo no mapa diz qual destes itens está faltando. Em uma rede Meraki, a lista de clientes do Meraki substitui os dois primeiros: verifique se o switch é um dispositivo de rede aqui, no mesmo site, e conte duas horas para um dispositivo novo aparecer.

Se o dispositivo está atrás de um switch não gerenciado ou de um hub, o switch gerenciado aprende cada MAC atrás dele em uma única porta, e é essa a porta que o mapa desenha: a verdade física como o switch gerenciado a vê.
:::

:::details Só alguns dispositivos descobertos foram importados
Uma importação de **Revisar resultados** responde a isso na última etapa: cada host que ela não importou e cada dispositivo que importou sem o monitor dele aparecem sob o motivo, e uma nova tentativa tenta de novo só os hosts que falharam. Para vê-la depois, clique em **Revisar resultados** na varredura e depois em **Ver resultados**.

Para uma regra de importação automática, o relatório da execução responde a isso, na caixa de diálogo que abre quando uma execução termina, e não em um log. Uma execução que parou no limite de lote diz isso e indica o que falta: aperte **Executar regra** de novo e ela continua de onde parou. Uma execução que terminou, mas reivindicou menos hosts do que você esperava, diz para onde foi o resto: vetado por uma regra de exclusão, já registrado naquele endereço, ou não correspondente aos critérios da regra.

Quando os dispositivos estão todos lá, mas os monitores não: dispositivos e monitores são trabalhos separados, então uma regra que ganhou o modelo de monitor depois que os dispositivos dela foram importados informa nenhum dispositivo importado e só monitores criados. É a regra fazendo exatamente o trabalho que faltava, não uma importação com falha; veja [Importar automaticamente com regras de importação automática](#importar-automaticamente-com-regras-de-importação-automática).
:::

:::details Uma tabela SNMP não mostra linhas
- O dispositivo não retornou nada sob esses OIDs de coluna. Faça o walk de um deles a partir da rede da sonda (`snmpwalk -v2c -c <community> <device> <column OID>`): uma coluna que o dispositivo não implementa não tem linhas.
- A visão SNMP que as suas credenciais usam pode não incluir essa subárvore; um usuário v3 restrito muitas vezes vê só o grupo de sistema e a IF-MIB.
- O status dos túneis Sophos exige SFOS v20 ou posterior; as contagens de clientes da Cambium mostram 0 antes do firmware 6.5.3.
- Uma tabela Wi-Fi continua vazia até o SNMP ser ativado onde o fabricante o configura (veja [Fabricantes de Wi-Fi compatíveis](#fabricantes-de-wi-fi-compatíveis)); os access points Juniper Mist e os access points AOS 10 do Aruba Central não respondem a SNMP de forma alguma.
- Uma tabela listada em **Waiting for the first walk** ainda não passou por walk; ela aparece depois da próxima sondagem SNMP bem-sucedida do dispositivo.
:::

:::details O cartão Transceptores não aparece
- O dispositivo não informa ópticos, ou nenhum que exponha via SNMP. Faça o walk da ENTITY-SENSOR-MIB a partir da rede da sonda (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): nenhuma linha significa que o agente não informa sensores dessa forma.
- **Walk Interfaces** está desativado nas configurações de sondagem do dispositivo: os transceptores são lidos com o walk das interfaces e associados às portas que ele encontra.
- A visão SNMP que as suas credenciais usam pode não incluir a ENTITY-MIB ou a tabela de transceptores do fabricante; um usuário v3 restrito muitas vezes vê só o grupo de sistema e a IF-MIB.
- Um switch Cambium cnMatrix informa os seus transceptores a partir do firmware 4.5.
:::

:::details Os traps não estão chegando
- Publique e libere UDP 162 até a sonda, ou a porta em `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Confira se o nome do host do dispositivo, ou um dos **Outros endereços** dele, é o endereço de onde ele envia traps: é assim que os traps são associados aos dispositivos.
- Procure na página da sonda e nos logs dela erros de bind: a porta em uso, ou falta de privilégios para uma porta abaixo de 1024.
:::

:::details Os traps SNMPv3 são recusados
- Abra **Monitores → Configurações → Sondas** e escolha a sonda: o cartão **Traps SNMP** dela lista cada origem recusada com o motivo e o que mudar.
- O usuário SNMPv3 precisa pertencer a um dispositivo atribuído a essa sonda: às credenciais próprias dele, ao perfil de credenciais dele ou ao padrão do site dele. Um usuário de um dispositivo atribuído a outra sonda não conta.
- Um inform também precisa do ID de motor da sonda, mostrado no mesmo cartão. Um dispositivo que recebeu um ID errado aparece como enviando a outro ID de motor.
- Em uma sonda global não há esse cartão: as páginas **Visão geral** e **Registros** de cada dispositivo listam as recusas que vieram dele, inclusive as de um dispositivo adicionado pelo nome DNS.
- Depois de uma alteração, a sonda adota os novos usuários em menos de um minuto.
:::

:::details Testar o SNMP a partir da rede da sonda
Antes de adicionar credenciais a um dispositivo, teste-as com as ferramentas de linha de comando a partir da própria rede da sonda:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Uma resposta com a descrição do dispositivo significa que a sonda consegue fazer o walk dele com essas credenciais.

Depois que o dispositivo é adicionado, a página **Walk SNMP** dele faz esse teste por você a partir da sonda, com as credenciais que o OneUptime guarda para ele, e lista tudo o que o dispositivo responde: veja [Encontrar OIDs com um walk SNMP](#encontrar-oids-com-um-walk-snmp).
:::

## Próximos passos

:::cards
- [Sites de rede](/docs/monitor/network-sites): Agrupe dispositivos em lugares e resuma a saúde deles ao longo da árvore.
- [Tráfego de rede](/docs/monitor/network-traffic): Veja quem fala com quem a partir dos registros de fluxo dos seus dispositivos.
- [Eventos de rede](/docs/monitor/network-events): Veja o que os seus dispositivos relatam no syslog, e receba alertas sobre isso.
- [Guias por fornecedor de rede](/docs/monitor/network-vendor-guides): Sophos, Extreme e Cambium, de ponta a ponta.
- [Captura de pacotes](/docs/probe/packet-capture): Capture pacotes na sonda de um dispositivo para o Wireshark.
:::
