# Casos de segurança e playbooks (SOAR)

O Eventos de segurança transforma o que as suas regras de detecção, a inteligência de ameaças e os produtos de segurança conectados encontram em casos: um caso para cada coisa que vale a pena investigar, com todas as detecções sobre o mesmo usuário, host ou endereço agrupadas nele. Os analistas tratam os casos em uma fila, e os playbooks respondem a eles, sozinhos ou com um clique.

:::cards
- [De onde vêm os casos](#de-onde-vêm-os-casos): Regras de detecção, inteligência de ameaças, produtos conectados, risco de entidades e pessoas.
- [Tratar um caso](#tratar-um-caso): Atribua-o, investigue as entidades dele e feche-o com um veredito.
- [Prioridades e status dos casos](#prioridades-e-status-dos-casos): Renomeie, mude a cor e a ordem, e adicione os seus.
- [Metas de resposta](#metas-de-resposta): Quão rápido um caso de cada prioridade deve ser assumido e contido.
- [Notificações](#notificações): Quem fica sabendo de um novo caso, de uma atribuição, de uma meta de resposta, de uma tarefa e de uma etapa aguardando aprovação.
- [Playbooks](#playbooks): Etapas que rodam em um caso, com aprovação onde ela importa.
- [A visão geral](#a-visão-geral): O que precisa de alguém agora, e com que rapidez os casos são tratados.
:::

## Como funciona

```mermaid title="De uma detecção a um caso fechado"
flowchart TB
    subgraph sources["Detecções"]
        direction LR
        rules["Regras de<br/>detecção"] ~~~ intel["Inteligência<br/>de ameaças"] ~~~ products["Produtos<br/>conectados"]
    end
    sources --> group{"Um caso aberto sobre<br/>a mesma entidade?"}
    group -->|"Sim"| join["A detecção<br/>entra no caso"]
    group -->|"Não"| open["Um novo caso é aberto"]
    join --> playbooks["Os playbooks rodam"]
    open --> playbooks
    playbooks --> work["Um analista<br/>trata o caso"]
    work --> close["Fechado com um veredito"]
```

Abra **Produtos → Eventos de segurança → Casos de segurança → Casos abertos** para a fila. **Atribuídos a mim**, **Não atribuído**, **Casos fechados** e **Todos os casos** são páginas próprias ao lado, cada uma listando os casos que o nome diz.

## Antes de começar

Os casos e os playbooks seguem os três papéis de segurança. Proprietário do projeto e Administrador do projeto podem fazer tudo.

| Papel | O que pode fazer |
| --- | --- |
| Administrador de segurança | Tudo, inclusive excluir casos, remover evidências e configurar playbooks |
| Membro de segurança | Abrir, atribuir, alterar e fechar casos, escrever notas, trabalhar em tarefas, adicionar evidências, executar playbooks e aprovar ou rejeitar as etapas deles |
| Visualizador de segurança | Ler casos, detecções, notas, tarefas, evidências, playbooks e as execuções deles |

Cada uma dessas ações também pode ser concedida separadamente, de criar um caso a aprovar as etapas de um playbook; veja [Referência de permissões](/docs/permissions/reference).

## De onde vêm os casos

| Origem | Abre um caso quando | Como desativar |
| --- | --- | --- |
| Regras de detecção | Uma regra corresponde | **Abrir um caso ao corresponder**, na etapa **Ao corresponder** da regra |
| Inteligência de ameaças | Um evento cita um indicador conhecido | **Abrir um caso ao corresponder**, na etapa **Ao corresponder** do feed |
| Produtos conectados | Um alerta do próprio produto é importado no limite da conexão ou acima dele | **Abrir casos a partir de** definido como **Nunca**, na etapa **Consulta periódica** da conexão |
| Produtos de segurança nos seus logs | Uma ameaça que um firewall, um IDS ou um produto de endpoint escreve nos seus logs está no limite de Seus logs ou acima dele | **Abrir casos a partir de** definido como **Nunca**, em **Seus logs** |
| Risco de entidades | O risco de um usuário, host ou endereço atinge o limite do projeto | **Casos de risco**, em **Configurações → Pontuação de risco** |
| Pessoas | Alguém abre um em **Casos de segurança**, ou com **Abrir caso** no painel de um evento | Não há como |

Todas as origens abrem casos por padrão, exceto o risco de entidades em projetos criados antes de ele existir: neles, ative primeiro **Casos de risco** ([Risco de entidades](/docs/telemetry/security-entity-risk)). Uma conexão abre casos para **Alta e acima**, a menos que você escolha outro nível; os alertas abaixo dele continuam sendo importados como eventos. **Seus logs** faz o mesmo com as ameaças dos seus logs.

Quando chegam de uma vez mais ameaças do que é possível abrir em casos na hora, as mais graves abrem os seus primeiro e as outras aguardam. O OneUptime passa por elas minuto a minuto, e **Conexões** mostra quantas ainda aguardam e desde quando, sob a **Integridade** de um produto ou em **Seus logs**. No máximo 10.000 aguardam por uma conexão ou por **Seus logs**: além disso, as menos graves não abrem nenhum caso e ficam apenas como eventos. Dos alertas que um produto já tinha quando você o conectou, só os 200 mais graves abrem casos. Em uma conexão ativada, **Importar este intervalo de tempo** abre casos para os alertas que nenhuma consulta leu ainda; os mais antigos ficam apenas como eventos.

### Como as detecções são agrupadas

Uma detecção é sobre uma entidade: o valor pelo qual a regra dela agrupa, como o endereço IP de uma regra de força bruta, ou o indicador que uma correspondência de inteligência de ameaças cita. Uma detecção sem entidade fica sozinha.

- Quando um caso aberto já é sobre essa entidade, a detecção entra nele. As entidades do caso e o mapeamento ATT&CK dele crescem, e a prioridade dele sobe até a da detecção, nunca desce.
- Quando nenhum caso aberto é sobre ela, um novo caso é aberto, com o nome e a prioridade da detecção.
- Uma detecção que dispara de novo aumenta a contagem na própria linha em vez de acrescentar outra.

A prioridade de um caso vem da gravidade da detecção, na prioridade predefinida do projeto para esse nível, qualquer que seja o nome que você deu a ela:

| Gravidade | Prioridade |
| --- | --- |
| Critical ou Fatal | Crítico |
| High | High |
| Medium, Unknown ou Other | Medium |
| Low | Low |
| Informational | Informativos |

## Tratar um caso

Os casos de um projeto novo passam por quatro status, que você pode renomear e completar com outros (veja [Prioridades e status dos casos](#prioridades-e-status-dos-casos)). Um caso pode pular um, como um falso positivo fechado direto de Novo, e pode ser reaberto.

| Status | Significado |
| --- | --- |
| Novo | Ninguém olhou para ele ainda |
| Investigando | Alguém está apurando o que aconteceu |
| Contained | A ameaça não pode mais causar danos; a limpeza ainda está por fazer |
| Fechado | Concluído, com um veredito sobre o que era |

Um caso tem um menu lateral próprio, como um incidente, e cada parte do caso é uma página própria:

| Seção do menu lateral | Páginas |
| --- | --- |
| **Visão geral** | **Visão geral**, **Linha do tempo** |
| **Investigação** | **Desenrolar**, **Detecções**, **Entidades**, **Sinais conectados**, **Evidências**, **Tarefas**, **Playbooks** |
| **Notas** | **Notas privadas** |
| **Avançado** | **Campos personalizados**, **Registros de auditoria**, **Excluir caso**, recolhidos até você clicar em **Avançado** |

Cada página mantém no topo o cabeçalho do caso: número, prioridade, status e título, **Atribuir a mim**, **Executar playbook**, **Declarar incidente** e **Fechar caso** e, no menu ⋯ ao lado, **Definir prioridade**, **Atribuir a outra pessoa**, **Alterar status**, **Editar caso** e **Excluir caso**. Assim o caso pode ser tratado de qualquer uma das suas páginas, e um link para o caso continua abrindo a **Visão geral** dele. Quando a prioridade do caso tem metas de resposta, o cabeçalho também diz quando vence a próxima ([Metas de resposta](#metas-de-resposta)).

- **Visão geral**: a descrição, os rótulos e as etapas de status do caso, quem está com ele e o que o abriu, e os números dele: quantas detecções tem, há quanto tempo está aberto e quanto tempo levou para ser reconhecido e contido. Sob **Tempo até a confirmação** e **Tempo até a contenção**, ela mostra como o caso está em relação às suas metas de resposta.
- **Por que este caso foi aberto**, na **Visão geral**: a detecção que abriu o caso e como a regra dela dispara (o limite, o campo pelo qual agrupa e a janela em que conta), quantos eventos corresponderam, de onde vieram e em que período, o que a regra procura e até onde as requisições chegaram. Sob **Correspondências**, os próprios eventos, do mais antigo ao mais recente: cada um com o que a regra procura destacado, até onde a requisição dele chegou, a linha de log ou o produto de onde veio, e o **Traço**, os **Registros** e a **Exceção** dele a um clique; a linha de log de onde ele veio abre no explorador de registros, direto nessa linha. Clique em um evento para vê-lo por inteiro, com a linha de log da qual foi lido. **Guardar neste caso**, na linha do evento ou no painel dele, guarda o evento na página **Evidências** do caso, nomeando a detecção à qual ele correspondeu; um evento que o caso já guarda diz isso, e o abre lá. Ao disparar, uma detecção guarda até 25 dos eventos que corresponderam a ela e lista esses eventos, mesmo depois que a retenção deles termina; a sua função vê os que vêm das fontes que ela pode ler. Uma regra que dispara para muitos grupos de uma vez, também uma regra de correlação, guarda eventos de cada um deles: no máximo 1.000 no total, então cada um guarda pelo menos 10, e até 25 quando dispara de novo. Para uma detecção de quando as detecções ainda não guardavam os eventos, as correspondências de uma regra são as da própria condição dela, para o grupo da detecção, nas janelas em que ela disparou; uma correspondência de inteligência de ameaças lista os eventos que contêm o indicador dela, e o alerta de um produto conectado, o evento tal como foi enviado. **Onde olhar em seguida** abre tudo sobre o endereço ou o usuário de que a detecção trata, os eventos e as linhas de log que o citam, os registros dos serviços de onde vieram as linhas de log dela e os traços das requisições dela, cada um na janela da detecção, além do **Desenrolar** e dos **Sinais conectados** do caso. As demais detecções do caso ficam recolhidas em **Outras detecções do caso**.
- **Foi uma violação de dados?** e **Notificações de violação**, na **Visão geral** de um caso sobre um repositório de dados: por quanto tempo o repositório ficou aberto, quem podia lê-lo, de quem eram os dados, os segredos a trocar e as leis sobre violações de dados que podem se aplicar, com as notificações que o OneUptime AI redigiu para uma pessoa editar e copiar. Veja [Foi uma violação de dados?](#foi-uma-violação-de-dados).
- **Plano de resposta**, na **Visão geral**: o que fazer com o caso agora, o mais urgente primeiro, sob **Confirmar que é real**, **Conter a ameaça**, **Corrigir o que permitiu isso** e **Fechar o caso**. Cada etapa é sobre este caso: os endereços, usuários e hosts dele, até onde as requisições dele chegaram, com o que a regra dele diz que também pode disparar, as táticas e técnicas ATT&CK às quais as detecções dele correspondem e os playbooks que o projeto tem. As etapas próprias de uma regra de detecção, escritas sob **Etapas de resposta** no formulário dela, vêm primeiro na parte do plano em que ficam, e as regras da biblioteca de regras vêm com etapas próprias. Uma etapa que o OneUptime pode fazer tem um botão próprio: **Atribuir a mim**, **Adicionar exceção** com a regra e o endereço já preenchidos, **Executar playbook** com o playbook que suspende a conta ou aplica a contenção ao host, ou com aquele que o OneUptime AI sugere, **Declarar incidente**, **Marcar como contido** e **Fechar caso**. A etapa de um endereço público o bloqueia com um clique, **Bloquear por 24 horas**, assim que um destino aplica sua lista de bloqueio (veja [Bloquear um endereço a partir de um caso](#bloquear-um-endereço-a-partir-de-um-caso)). Uma etapa que o OneUptime não pode fazer, como bloquear um domínio no seu filtro DNS, diz **Fora do OneUptime**, com o valor a um clique da área de transferência. Onde uma conexão bloqueia em cada máquina (veja [Lista de bloqueio](#lista-de-bloqueio)), bloquear o domínio, o arquivo ou o servidor de comando e controle do caso também é um clique: **Bloquear por 7 dias**, ou **Bloquear arquivo** por 30 dias, coloca-o na lista de bloqueio, e a etapa fica concluída assim que o Microsoft Defender ou o CrowdStrike Falcon aplica o bloqueio. Marque uma etapa quando ela estiver concluída: ela fica guardada como uma das **Tarefas** do caso, concluída, com quem a fez e quando. As etapas que o próprio caso decide se marcam sozinhas: ele está atribuído, um incidente foi declarado, um playbook rodou, ele está contido ou fechado. Assim que todas as etapas que contêm a ameaça estiverem concluídas, o plano oferece **Marcar como contido**, que registra o tempo até a contenção do caso. Quando o OneUptime AI já classificou o caso, a avaliação dele abre o plano, e as etapas que ele sugere ficam recolhidas sob as do próprio plano. O OneUptime verifica por conta própria a maioria das etapas e diz, ao lado de cada uma, o que encontrou: veja [Como o OneUptime verifica uma etapa](#como-o-oneuptime-verifica-uma-etapa).
- **OneUptime AI**, na **Visão geral**: o que o OneUptime AI concluiu do caso, a prioridade e o playbook que ele sugere, e as evidências por trás. Veja [OneUptime AI na segurança](/docs/telemetry/security-ai).
- **Impacto**, na **Visão geral**: o que o caso coloca em risco: se o OneUptime viu os registros dele serem alcançados pela internet, quem é dono deles, o que mudou por último neles, e os dados em risco - os repositórios com dados sensíveis que o caso nomeia ou que os usuários e funções dele podem alcançar (veja [Integrações da Segurança de dados](/docs/data-security/integrations#security-operations)). Abra-o para ver o que cada registro chama e por quem é chamado, os monitores e páginas de status que o observam e as máquinas com que os endereços do caso conversaram.
- **MITRE ATT&CK**, na **Visão geral**: as táticas e técnicas às quais as detecções dele correspondem, cada uma com um link para a própria página em attack.mitre.org.
- **Linha do tempo**: tudo o que aconteceu com o caso, com quem fez.
- **Desenrolar**: o que aconteceu, em ordem, em todo o OneUptime: cada detecção e os eventos de segurança por trás dela, até onde as solicitações chegaram, as exceções que lançaram, as mudanças nos registros que o caso cita, os incidentes e alertas abertos neles e o que a equipe fez. As muitas sondagens de um scanner são uma linha só, e cada linha abre o que cita, como o trace da solicitação ou a exceção.
- **Detecções**: o que disparou para abrir o caso ou entrar nele, com que frequência, e o último evento correspondente.
- **Entidades**: os usuários, hosts e endereços de que o caso trata, com a atividade deles em todos os seus eventos de segurança dos últimos 7 dias. Cada um abre em **Correlacionar**.
- **Sinais conectados**: os hosts, clusters, serviços e membros que o caso nomeia, como o OneUptime os conhece, e o que acontecia em cada um em torno das detecções dele: os seus registros, traços e métricas, o que está aberto neles e o que mudou. Veja [Sinais conectados](/docs/telemetry/security-connected-signals).
- **Evidências**: os arquivos, links e eventos de segurança guardados no caso, cada um com quem o adicionou e quando. O botão **Adicionar arquivo** envia um arquivo de até 10 MB e registra o SHA-256 do que foi enviado, para que quem o baixar depois possa conferir que é o que foi guardado; o botão **Adicionar link** aponta para evidências guardadas em outro lugar. Só um Administrador de segurança pode remover uma evidência, e a **Linha do tempo** do caso diz o que foi adicionado e removido. Um evento de segurança é guardado aqui como era, com **Adicionar ao caso** em **Eventos** ou na página de uma [caçada](/docs/telemetry/security-events#caçadas), ou com **Guardar neste caso** em um evento que correspondeu a uma detecção, e **Ver evento** o abre. A etapa **Preserve the evidence** de um playbook também guarda aqui os eventos por trás das detecções do caso.
- **Tarefas**: o que precisa ser feito no caso, quem está fazendo e se já foi feito. Adicione uma tarefa em uma linha, entregue-a a alguém e marque-a quando estiver concluída. A pessoa que recebe a tarefa é avisada, a menos que a tenha pegado ela mesma, e o menu mostra quantas tarefas estão abertas ao lado de **Tarefas**. A etapa **Adicionar tarefas** de um playbook também adiciona tarefas e deixa de fora as que o caso já tem.
- **Playbooks**: o que cada playbook fez no caso, etapa por etapa, e as etapas aguardando aprovação. Enquanto houver execuções aguardando, o menu mostra quantas ao lado de **Playbooks**.
- **Notas privadas**: o que a equipe escreveu sobre o caso. O menu **Modelos** do editor coloca um dos modelos de notas do projeto em uma nota.
- **Campos personalizados**: os campos próprios do projeto, preenchidos para este caso, e **Editar campos** para alterá-los. Assim que o projeto tem um campo, a **Visão geral** também os mostra, no seu último cartão. Veja [Campos personalizados, modelos de notas e numeração](#campos-personalizados-modelos-de-notas-e-numeração).
- **Registros de auditoria**: cada alteração feita no caso, e quem a fez. Veja [Registros de auditoria](/docs/configuration/audit-logs).
- **Excluir caso**: exclui o caso para sempre, com as detecções, notas, linha do tempo e execuções de playbooks dele. Para manter o registro, feche-o com um veredito.

### Como o OneUptime verifica uma etapa

Uma marcação diz que alguém fez uma etapa. O OneUptime também verifica por conta própria as etapas do **Plano de resposta** de um caso, com base no que de fato aconteceu: a cada minuto enquanto o caso está aberto, e na hora quando uma etapa é marcada, uma tarefa muda ou um playbook contém algo. Ao lado de cada etapa que verificou, o plano diz o que encontrou:

| Ao lado da etapa | Significa |
| --- | --- |
| **Verificado pelo OneUptime** | O OneUptime viu a etapa concluída, e ela se sustenta. Ninguém precisa marcá-la |
| **Parece concluída** | O que o OneUptime vê combina com a etapa concluída, mas não prova. **Confirmar** a marca como sua |
| **Ainda não concluída** | O OneUptime vê que a etapa ainda está por fazer |
| **O OneUptime não consegue dizer** | O OneUptime não tem com o que verificar a etapa, e diz por quê, com **Como deixar o OneUptime verificar isto** |
| **Deixou de se sustentar** | A etapa foi concluída e deixou de funcionar, como um endereço bloqueado que volta a passar |
| **Não necessário por enquanto** | Nada aconteceu que peça a etapa |

**Como sabemos**, ao lado do que o OneUptime encontrou, abre o resto: o que mais ele viu, um link para os traços ou para o produto que leu, e quando verificou. O progresso do plano conta as etapas que o OneUptime verificou por conta própria, como em "4 de 9 concluídas, 3 verificadas pelo OneUptime".

| Etapa | O que o OneUptime lê |
| --- | --- |
| Bloquear o endereço | Se um destino mantém um bloqueio do endereço da sua [lista de bloqueio](#lista-de-bloqueio) e o leu de volta, e se as requisições do endereço ainda chegam ao seu app, nos traços e nos registros de acesso dele. Um bloqueio que um destino mantém é verificado; um bloqueio que nada aplica, não. Um endereço que fica em silêncio sem bloqueio parece concluído: pode ter sido bloqueado, ou simplesmente ter parado |
| Verificar que nada mais passou | Como terminou cada requisição do endereço desde a primeira detecção do caso. Quando o seu app recusou todas, a etapa está verificada |
| Suspender a conta | A conta no Okta, no Microsoft Entra ID ou no Google Workspace: suspensa, ou desativada com as sessões encerradas depois que o caso foi aberto |
| Tirar o host da rede | O host no CrowdStrike Falcon ou no Microsoft Defender for Endpoint: contido ou isolado |
| Bloquear o domínio, o arquivo ou o servidor em cada máquina | O bloqueio dele na lista de bloqueio: concluído enquanto o Microsoft Defender ou o CrowdStrike Falcon o aplica, não concluído enquanto está a caminho ou foi recusado, o que a etapa informa |
| Declarar um incidente | Se uma requisição passou pelas verificações do seu app, ou se um monitor dos serviços que ela alcançou caiu, enquanto o caso estava aberto. Até lá, a etapa não é necessária por enquanto |
| Descartar um falso positivo | Nada: só você pode descartá-lo. A etapa lista o que o OneUptime sabe sobre o endereço: se algum dos seus registros o tem, os feeds de inteligência de ameaças que o listam, e os usuários conectados que o usaram nos últimos 30 dias |
| Corrigir a rota visada pelo ataque | As requisições de ataque para a rota, nos traços e nos registros do seu app, antes e depois de uma alteração entrar em produção no serviço por trás dela: um pull request aberto pela etapa **Fix the code with AI** de um playbook, um que você vinculou com **Vincular pull request**, ou qualquer deploy ou nova versão do serviço. Assim que requisições suficientes do mesmo ataque tiverem sido recusadas desde então, ou mantidas fora do banco de dados quando antes chegavam a ele, a etapa está verificada. Sem nenhum ataque desde então, ela diz que não houve tentativas desde a correção, e parece concluída |
| Redefinir a senha | A conta no Okta ou no Microsoft Entra ID: a senha dela foi alterada, e as sessões dela foram encerradas, depois que o caso foi aberto. O Google Workspace não informa quando uma senha mudou, então o OneUptime não consegue dizer |
| Garantir que as contas usem MFA | Cada conta visada pelo ataque, no Okta, no Microsoft Entra ID ou no Google Workspace: um fator ativo, um método de MFA ou a verificação em 2 etapas. Com MFA em todas elas, a etapa parece concluída: nenhum produto diz se as contas são bloqueadas após logins com falha, então é você quem confirma |
| Desfazer as alterações na conta | O que os eventos do caso dizem que o ataque deu às contas - uma função de administrador, uma política, um grupo, um app, um dispositivo de MFA, uma chave ou uma senha, uma conta que ele criou - e, na AWS, as funções que ele criou, às quais deu uma política ou que fez confiar em outra pessoa, cada item lido de volta no Okta, no Microsoft Entra ID, no Google Workspace ou no AWS IAM. Com tudo o que o OneUptime conseguiu ler de volta desfeito, a etapa parece concluída, nunca verificada: uma alteração feita de outra forma pode não estar nos eventos do caso. O que ele não consegue ler de volta, como uma alteração em um produto com o qual não tem conexão, a etapa nomeia um por um para você confirmar, com o que conceder para que ele consiga ler de volta |

- Uma etapa feita fora do OneUptime também conta. Bloqueie o endereço no seu próprio firewall, e o OneUptime vê as requisições dele pararem; suspenda a conta no Okta, e o OneUptime lê isso de volta.
- Você ainda pode marcar uma etapa por conta própria, mesmo uma que o OneUptime não vê concluída. Uma etapa que o OneUptime verificou não precisa de marcação.
- Quando uma etapa concluída deixa de se sustentar, o plano diz isso no topo, a **Linha do tempo** do caso diz o que o OneUptime viu, e as pessoas que cuidam do caso são avisadas: veja [Notificações](#notificações).
- O OneUptime não consegue ver as requisições de um endereço quando o seu app não lhe envia traços nem registros, quando os traços dele não dizem de qual endereço veio cada requisição, ou quando trazem os endereços da Cloudflare ou de um balanceador de carga na frente do seu app em vez dos endereços dos seus visitantes. Registre o endereço da própria conexão e o cabeçalho `X-Forwarded-For` nos spans de servidor do seu app, e garanta que o proxy na frente dele seja um em que o Eventos de segurança confia: veja [Qual endereço um evento indica](/docs/telemetry/security-events#qual-endereço-um-evento-indica).
- O OneUptime lê contas e hosts pelas conexões do projeto com os produtos que os têm, as mesmas que [Respondendo com o OneUptime](#respondendo-com-o-oneuptime) usa. Sem nenhuma, ele não consegue dizer.
- Um produto que não responde, ou uma leitura que falha, nunca conta como uma etapa não concluída: a etapa diz que o OneUptime não conseguiu verificá-la agora, e o OneUptime tenta de novo em alguns minutos, depois após uma espera duas vezes maior a cada vez que ainda não consegue, e pelo menos uma vez por hora. As requisições de um endereço ao seu app são contadas uma única vez, um quarto de hora por vez, quando esse quarto de hora completa uma hora. Por isso cada verificação lê só mais ou menos a última hora dos seus traços e registros, por mais que o seu app envie: um traço ou uma linha de registro que chega ao OneUptime mais de uma hora depois da requisição não é contado. Um caso cujas requisições ainda não foram contadas, como um que já estava aberto antes da sua atualização, é contado uma hora de requisições por vez, com uma nova verificação a cada minuto. Até lá, as etapas dele dizem que o OneUptime não conseguiu ler as requisições do seu app agora.
- A correção de uma rota só é verificada quando o próprio ataque passa a ser recusado: um deploy sozinho não é uma correção. O OneUptime espera até que tantos ataques tenham sido recusados desde que a correção entrou em produção que, no ritmo em que passavam antes, pelo menos um quase certamente (95%) teria passado se nada tivesse mudado, e nunca menos de 3. A etapa diz quantos ela espera e observa a rota por 7 dias depois que a correção entra em produção, como em "Observando /api/search até 27 de novembro". Quando quase nenhum passava antes, os ataques não podem mostrar que uma correção funcionou, e a etapa fica em **Parece concluída** para você confirmar.
- O OneUptime vê uma correção entrar em produção quando vê os deploys do serviço: envie-os ao OneUptime ou informe `service.version` na telemetria do seu app (veja [Deploys e alterações](/docs/telemetry/change-events)). Um pull request aberto por **Fix the code with AI** fica guardado no caso, e o deploy dele é associado ao commit dele. Requisições detidas na sua borda, pela Cloudflare por exemplo, nunca chegaram ao seu app, então não dizem nada sobre a correção.
- Corrigiu a rota em um pull request seu? **Vincular pull request**, na etapa de correção da rota, recebe o endereço dele. O OneUptime o acompanha como acompanha os próprios: lê quando ele é mesclado, associa o commit de merge dele ao deploy que o colocou em produção, e a etapa então diz "Desde que v2.4.1 entrou em produção…", com o pull request a um clique. O repositório dele precisa estar conectado em Código (GitHub, GitLab, Forgejo ou Gitea), para que o OneUptime possa lê-lo; um pull request hospedado em outro lugar é recusado, com o motivo, e a correção ainda conta assim que um deploy do serviço é registrado. Vincular um exige uma função que possa tratar as tarefas do caso; todos que podem ver o caso veem os vínculos e, à medida que acontecem, sem recarregar, um vínculo adicionado ou removido, o merge dele e o deploy que o colocou em produção. A **Linha do tempo** do caso diz quem vinculou um, quando ele entrou em produção e quem removeu um.
- As alterações que um ataque fez nas contas são lidas dos eventos do caso: o System Log do Okta, o registro de auditoria do Microsoft Entra ID, o registro de auditoria do Google Workspace e o AWS CloudTrail. Uma alteração que continua lá deixa a etapa em **Ainda não concluída**, e a etapa a nomeia; uma alteração desfeita que voltou deixa a etapa em **Deixou de se sustentar**. O OneUptime nunca desfaz uma alteração por conta própria: ela pode ter sido feita pelo próprio dono da conta. Lê-las de volta exige, no Okta, um token de API de um administrador que gerencie os usuários e os apps; no Microsoft Entra ID, as permissões de aplicativo Directory.Read.All e UserAuthenticationMethod.Read.All; no Google Workspace, os escopos que [Contenção](#contenção) lista, e `https://www.googleapis.com/auth/admin.directory.group.member.readonly` para um grupo; na AWS, a [conexão de nuvem](/docs/telemetry/cloud-accounts#verificações-de-casos-de-segurança) da conta com **Verificações de casos de segurança** ativado.
- Cada alteração na AWS só é lida de volta por meio de uma conexão de nuvem que alcança a conta em que ela foi feita: aquela cujos **Logs de auditoria da nuvem** leram o evento do CloudTrail dela, uma função nessa conta, a da sua organização, ou uma chave de acesso dessa conta. Uma conexão com **Verificações de casos de segurança** desativado não é consultada, então nenhuma chamada recusada aparece no seu CloudTrail: a etapa nomeia a alteração para você confirmar e diz para ativar essa configuração. Abaixo da etapa, cada alteração é marcada como desfeita, ainda presente ou para você confirmar, ao lado de como deixar o OneUptime ler o resto, que leva à conexão em Nuvem → Conectar, ou a Nuvem → Conectar para conectar a conta, se você puder vê-lo: ao formulário da conexão se você puder alterá-la, e senão à lista de conexões aberta nessa conexão, com o nome dela, até você escolher **Mostrar todas as conexões**. A linha que diz qual escopo falta a uma conexão do Google Workspace leva do mesmo jeito a essa conexão em Eventos de segurança → Conexões.
- As alterações de uma função são lidas do mesmo jeito. Uma função que o ataque criou fica lá até ser excluída, e uma política que ele deu a uma função, até ser removida. Ler não desfaz uma política de confiança, então a política de confiança atual da função é comparada com as que o ataque definiu: desfeita assim que a função não deixa entrar nenhuma das contas externas nem dos provedores de identidade que elas deixavam entrar, ainda presente enquanto for a última que o ataque definiu, e para você confirmar nos outros casos. O OneUptime nunca exclui nem edita uma função.
- Abaixo de uma função, a etapa nomeia quem ela deixa entrar: as contas externas em que a política de confiança dela confia, e cada provedor de identidade que ela deixa entrar, por exemplo o provedor OIDC do GitHub Actions, o Google, o Amazon Cognito ou um provedor SAML, com a claim à qual as condições dela prendem o token, como em "Tokens de token.actions.githubusercontent.com podem assumir a função Deploy quando a claim sub deles corresponde a repo:octo-org/app:*". Uma via de entrada aberta a qualquer pessoa é marcada: uma política de confiança que confia em todas as contas da AWS, uma que deixa entrar o GitHub Actions ou outro provedor que todas as organizações compartilham sem limitar a claim que diferencia as organizações (`sub` para o GitHub Actions, `aud` para o Amazon Cognito e o Google), mesmo com um curinga no lugar da organização, e uma que deixa entrar um provedor seu sem limitar `sub` nem `aud`.
- Uma política em linha que o ataque escreveu em um usuário ou uma função é lida pelo documento dela, já que escrever uma substitui o documento de uma política com esse nome: ainda presente enquanto o documento dela for o que o ataque escreveu, e desfeita assim que a política é excluída ou o documento dela passa a ser outro, como o antigo colocado de volta. O OneUptime guarda os primeiros 1.000 caracteres de cada valor de um evento do CloudTrail, então lê de novo por inteiro um documento mais longo, ou uma política de confiança mais longa, no histórico de eventos do CloudTrail da conta, que guarda 90 dias. Você a confirma quando o OneUptime não consegue saber: a AWS se recusou a ler o documento, o histórico de eventos já não tem o do ataque, ou a política voltou a um que os eventos do caso mostram escrito antes, que pode ser o antigo ou o primeiro do ataque.
- Ler os métodos de MFA de uma conta no Microsoft Entra ID exige a permissão de aplicativo UserAuthenticationMethod.Read.All, além das que [Contenção](#contenção) lista.

**Marcar casos como contidos quando verificados**, em **Produtos → Eventos de segurança → Configurações → Status de casos**, passa um caso para Contido assim que cada etapa que o contém está **Verificado pelo OneUptime** ou **Não necessário por enquanto**. O tempo até a contenção é registrado, e a **Linha do tempo** do caso diz que o OneUptime verificou cada etapa que contém a ameaça. Uma etapa que só parece concluída, ou uma marcação, nunca faz um caso avançar sozinha. A configuração vem ativada em todo projeto, e um Proprietário do projeto ou Administrador do projeto pode desativá-la: aí um caso fica onde está até que alguém o marque como Contido.

Todos que podem ver um caso veem o que o OneUptime encontrou. Ninguém edita isso: quem discordar marca a etapa por conta própria, o que exige uma função que possa tratar as tarefas do caso.

### Bloquear um endereço a partir de um caso

Um endereço público de que o caso trata tem uma etapa própria no **Plano de resposta**. Enquanto um destino aplica sua lista de bloqueio, como Cloudflare, [AWS WAF](/docs/telemetry/cloud-aws-waf-blocklist) ou um firewall que lê uma lista, a etapa o nomeia, como em "Bloquear 35.205.11.131 em Cloudflare." **Bloquear por 24 horas** bloqueia o endereço ali, e o menu ao lado tem **Desafio em vez disso**, **Bloquear por 7 dias** e **Bloquear até a revogação**, que só um Administrador de segurança, um Administrador do projeto ou um Proprietário do projeto pode escolher. Pessoas passam em um desafio; scripts e clientes de API, não. Na página **Entidades** do caso, **Bloquear…** em um endereço faz o mesmo e pergunta por quanto tempo.

- Um bloqueio passa pelo mecanismo de playbooks, como o bloqueio de um playbook: fica guardado na página **Playbooks** do caso, na **Linha do tempo** dele e no registro de auditoria. Ele aguarda a aprovação de outra pessoa, a menos que você seja Administrador de segurança, Administrador do projeto ou Proprietário do projeto.
- Ele é recusado, com o motivo, para um endereço que as requisições do caso apenas alegavam, para um dos seus próprios endereços ou um protegido, e para um que um bloqueio já cobre.
- Um endereço que veio por um proxy privado que você não listou pode ter sido escrito pelo cliente: a etapa diz por qual proxy ele veio, por que o OneUptime não confia nesse proxy e como listá-lo em **Proxies confiáveis**, antes que você o bloqueie. Nada bloqueia automaticamente um endereço assim (veja [Proxies que trabalham no nível do TCP](/docs/telemetry/security-events#proxies-que-trabalham-no-nível-do-tcp)).
- Assim que um destino mantém o bloqueio, a etapa fica concluída e diz onde, desde quando, por quem e até quando, com **Revogar**. Enquanto nenhum destino o mantém, a etapa diz isso e não fica concluída.
- Enquanto nada aplica sua lista de bloqueio, a etapa diz como conectar Cloudflare, AWS WAF ou um firewall, e **Como bloqueá-lo** mostra o endereço no painel da Cloudflare, na AWS CLI, no nginx e no nftables.
- Fechar um caso como **Falso positivo** ou **Positivo benigno** oferece revogar os bloqueios que ele fez, marcados, nomeando cada um.
- Um endereço bloqueado nos 30 dias antes da abertura do caso diz isso, como em "Bloqueado duas vezes antes, a última em 12 de nov. (caso CASE-812).", e o botão dele oferece o próximo degrau da escada que a [resposta automática](/docs/telemetry/security-automatic-response) sobe: 1 hora, depois 24 horas, depois 7 dias, nunca menos de 24 horas a partir daqui. Quando o último bloqueio abrangeu o endereço como parte de uma rede mais ampla, a frase nomeia a rede, como em "Desafiado uma vez antes como parte de AS14061, em 12 de nov. (caso CASE-812).": uma rede desafiada pelo seu ASN em [Campanhas](/docs/telemetry/security-events#campaigns) conta para um endereço cujos eventos da Cloudflare citam esse ASN.
- Quando outros endereços enviaram as mesmas requisições com as mesmas ferramentas nos últimos 7 dias, o passo diz quantos, e **Bloquear a campanha inteira** os bloqueia junto com o endereço do caso em um só bloqueio que aguarda uma só aprovação, listando cada endereço. Cada endereço que você mantém fica marcado; um dos seus ou um protegido, um já bloqueado e um que um usuário conectado usou nos últimos 30 dias ficam de fora, com o motivo.

### Tratar casos a partir da fila

Você não precisa abrir um caso para tratá-lo. Nas listas da fila, o menu ⋯ na linha de um caso tem **Atribuir a mim**, **Atribuir a outra pessoa**, **Alterar status** e **Alterar prioridade**. Para tratar vários casos de uma vez, selecione-os e use as mesmas ações em **Ações em massa**: elas dizem quais casos foram alterados, quais ficaram como estavam e por quê.

- Para passar um caso a outra pessoa, use **Atribuir a outra pessoa** e escolha uma pessoa ou uma equipe. O caso de uma equipe aguarda em **Não atribuído** até que alguém da equipe o assuma.
- Um status que fecha um caso pede um veredito e uma nota de fechamento, como **Fechar caso** faz.
- Um caso fechado não é atribuído a ninguém. Para tratá-lo de novo, reabra-o com **Alterar status**.

### Fechar um caso

**Fechar caso** pede um veredito e uma nota de fechamento opcional:

| Veredito | Significado |
| --- | --- |
| True Positive | Uma atividade maliciosa ou não autorizada realmente aconteceu |
| Benign Positive | A atividade era real, mas esperada, como um teste de intrusão ou uma tarefa administrativa |
| False Positive | A detecção estava errada: a regra ou os dados interpretaram mal uma atividade normal |
| Undetermined | Não havia informação suficiente para dizer |

Os vereditos são contados na visão geral. Uma regra cujos casos continuam sendo fechados como False Positive é uma regra a ajustar.

Enquanto houver tarefas do caso ainda abertas, a janela **Fechar caso** diz quantas.

Um caso aberto a partir de alertas do Google SecOps também os fecha no Google SecOps, com o veredito e a nota de fechamento, quando a conexão dele tem **Fechar os alertas quando o caso deles for fechado** ativado: veja [Google SecOps](/docs/integrations/google-secops#fechar-os-alertas-quando-o-caso-deles-for-fechado).

### Declarar um incidente

**Declarar incidente** abre um incidente do OneUptime para o caso, com a severidade que você escolher, e liga os dois nos dois sentidos: a descrição do incidente cita o caso, e o cabeçalho do caso tem um link para o incidente. A partir daí, o plantão, as páginas de status e o postmortem assumem. É preciso um papel que possa tanto tratar casos quanto criar incidentes.

### Foi uma violação de dados?

Um caso sobre um repositório de dados responde, na **Visão geral** dele, à pergunta que toda exposição levanta. A Segurança de dados avalia por conta própria uma exposição Crítica de um repositório com dados Restritos ou Confidenciais, assim que abre o caso; qualquer outro caso sobre um repositório espera por **Avaliar esta exposição**, que pergunta qual repositório quando o caso trata de mais de um (veja em [Foi uma violação de dados?](/docs/data-security/integrations#foi-uma-violação-de-dados) como ela é calculada). **Foi uma violação de dados?** diz primeiro que não é aconselhamento jurídico e que nada é enviado a partir dele, e depois:

- a lei sobre violações de dados que vence primeiro: o que ela exige e de quem, o prazo dela nas unidades da própria lei - horas, dias corridos, dias úteis -, quando ele vence e quanto falta, contado a partir de quando a Segurança de dados encontrou a exposição. Um aviso que a lei exige imediatamente vem antes de todos os outros. Enquanto ninguém sabe onde moram os titulares dos dados, o cartão pergunta isso primeiro;
- se as leituras foram registradas, como "As leituras não foram registradas. Considere que os dados foram lidos." onde não foram, e quantas contas de fora da sua empresa podiam ler o repositório. Se o repositório for um bucket S3 que registra seus acessos, **Ler os logs de acesso** conta as leituras de fora das suas contas enquanto ele esteve aberto, e nomeia as contas externas para quem pode ver quem alcança o repositório;
- por quanto tempo o repositório ficou aberto, de quem eram os dados e os segredos a trocar, em **Por quanto tempo ficou aberto**, **De quem são os dados** e **Segredos a trocar**;
- em **Leis sobre violações de dados**, cada lei da tabela que pode se aplicar, depois as que podem se aplicar se algum titular morar em outro lugar, e as demais recolhidas até você mostrá-las. **Mostrar detalhes** diz quem é avisado, o que uma pessoa verifica antes que a lei se aplique, ou por que ela não se aplica, e tem um link para o texto da própria lei com o dia em que foi verificada. Em seguida vem, em palavras simples, o que a tabela não cobre. Enquanto ninguém disser em quais estados os titulares moram, as leis dos estados dos EUA ficam juntas, os avisos de cada estado sob o nome dele;
- em **Onde moram os titulares**, os países que os dados mostram e os locais que uma pessoa informa, que as leis seguem a partir de então. As regiões são chips, e os estados dos EUA uma lista para pesquisar, entre eles o Distrito de Colúmbia, Porto Rico, Guam e as Ilhas Virgens Americanas;
- em **O proprietário dos dados**, o interruptor **Guardamos estes dados para outra organização**. Ligado, ele adiciona os avisos que a lei exige que um fornecedor ou prestador de serviços envie ao proprietário dos dados, e o cartão diz quem o ligou ou desligou. Enquanto ninguém tiver informado, o que a tabela não abrange diz que esses avisos aguardam a resposta;
- em **A checklist do caso**, cada tarefa que o playbook **Fechar uma exposição de dados** adiciona, respondida pela avaliação, com **Abrir tarefas**. Nas **Tarefas** do caso, cada uma dessas tarefas mostra a mesma resposta sob o título, com um link de volta para **Foi uma violação de dados?**.

**Notificações de violação**, abaixo dele, contém o texto redigido pelo OneUptime AI: **O que isso significa**, depois a **Notificação ao órgão regulador**, a **Notificação aos titulares afetados** e o **Resumo interno**, cada um recolhido até você abri-lo, com **Copiar** ao lado e uma linha dizendo que é um rascunho, não aconselhamento jurídico. Quando alguém disse que a sua organização guarda os dados para outra, a **Notificação ao proprietário dos dados** vem primeiro entre as notificações: o que cada lei que pode se aplicar pede que você diga ao proprietário dos dados, dentro do prazo dela, como o aviso de um estado dos EUA ao proprietário, o de um associado comercial à sua entidade coberta segundo a HIPAA em até 60 dias, que identifica cada pessoa na medida do possível, e o de um operador ao seu controlador segundo o GDPR ou o UK GDPR sem demora injustificada, com o que o artigo 33(3) pede que o controlador notifique. Enquanto os dados são da sua própria organização, essa parte não existe, e um rascunho guardado de uma resposta anterior espera até que isso seja dito de novo. **Redigir com o OneUptime AI** redige cada parte que ninguém editou; **Editar** torna uma parte sua, nunca mais redigida. Um rascunho escrito antes de os fatos mudarem diz isso. **Exportar PDF** e **Exportar Markdown** baixam os avisos em um único documento - a avaliação, cada lei com sua fonte e cada parte como foi salva por último -, ainda como rascunhos, que começa dizendo que não é aconselhamento jurídico e que nada foi enviado.

Os cartões são exibidos para os leitores do caso que também podem ler o repositório e as descobertas dele. Avaliar, redigir, editar e informar onde moram os titulares e de quem são os dados também exigem permissão para editar o caso.

## Prioridades e status dos casos

Cada projeto tem suas próprias prioridades e status de caso, em **Produtos → Eventos de segurança → Configurações → Prioridades de casos** e **Status de casos**. Renomeie-os, mude a cor, arraste-os para outra ordem e adicione os seus, como um status "Triagem" ou uma prioridade "Emergência" acima de **Crítico**. Um nome novo aparece em todo lugar ao mesmo tempo: na fila, nas páginas dos casos e na visão geral, nas notificações, no Slack, no Microsoft Teams, no Mattermost e no Matrix, e nas mensagens dos playbooks.

Alguns são predefinidos, porque o OneUptime lê o que eles significam. Eles podem ser renomeados e mudar de cor, mas não excluídos nem arquivados, e mantêm sua ordem:

| Predefinido | O que o OneUptime faz com ele |
| --- | --- |
| O status novo | Casos novos começam nele |
| O status reconhecido | Chegar a ele registra quando o caso foi reconhecido, e **Reabrir** devolve a ele um caso fechado |
| O status contido | Chegar a ele registra quando o caso foi contido |
| O status fechado | **Fechar caso** leva um caso para ele, com um veredito |
| As prioridades Crítico, High, Medium, Low e Informativos | Uma detecção abre seu caso na prioridade da sua gravidade, e um caso que alguém abre começa em Medium |

- A posição de um status decide como conta um caso que está nele, como mostra a coluna **Conta como**: do status reconhecido para baixo, reconhecido; do status contido para baixo, contido; do status fechado para baixo, fechado. Um status que você adiciona fica logo acima do status fechado, e mover um caso para um status que o fecha pede um veredito antes.
- A posição de uma prioridade é a sua urgência, a mais urgente primeiro: **Para casos de pelo menos**, as escolhas de notificação e as regras do Slack, do Microsoft Teams, do Mattermost e do Matrix leem essa ordem. Uma prioridade que você adiciona vai para o fim, e a coluna **Gravidade da detecção** mostra quais detecções abrem seus casos em cada prioridade predefinida.

Para parar de usar um status ou uma prioridade seus, use **Arquivar** na linha dele. Ninguém pode escolhê-lo de novo, e a API, o Terraform e o MCP o recusam, mas os casos que o têm o mantêm, e você ainda pode filtrar por ele. Os valores arquivados ficam listados na seção recolhida **Status de caso arquivados** ou **Prioridades de caso arquivadas** abaixo da tabela, onde **Desarquivar** traz um de volta. **Excluir** é recusado enquanto houver casos com o valor ou um playbook que parta da prioridade.

## Metas de resposta

Uma meta de resposta é a rapidez com que um caso deve ser tratado: **Confirmar em até**, quanto tempo um caso novo pode esperar até alguém assumi-lo, e **Conter em até**, quanto tempo pode levar para ser contido ou fechado. Cada prioridade de caso tem as suas, em **Produtos → Eventos de segurança → Configurações → Metas de resposta**: o botão **Editar** na linha de uma prioridade define suas duas metas, em minutos, horas ou dias, até um ano, e uma meta vazia significa sem meta. As prioridades de um projeto novo começam com estas:

| Prioridade | Confirmar em até | Conter em até |
| --- | --- | --- |
| Crítico | 15 minutos | 4 horas |
| High | 1 hora | 1 dia |
| Medium | 12 horas | 3 dias |
| Low | 1 dia | 7 dias |
| Informativos | Sem meta | Sem meta |

Um projeto criado antes das metas de resposta não tem nenhuma até alguém defini-las.

- Os prazos de um caso são definidos quando ele abre, a partir das metas da sua prioridade. Uma meta alterada depois vale para os casos abertos em seguida.
- Um caso é confirmado assim que alguém o assume: uma pessoa é atribuída, ou ele passa para um status que conta como confirmado. Ele é contido assim que chega a um status que conta como contido, ou é fechado.
- Quando a prioridade de um caso muda, uma meta que ele já cumpriu ou perdeu fica como estava. Uma prioridade mais alta aproxima um prazo: a nova meta conta a partir da mudança, a menos que o prazo antigo venha antes. Uma prioridade mais baixa o adia, nunca o antecipa: a nova meta conta a partir da abertura do caso. Uma prioridade sem meta mantém o prazo de um caso elevado e apaga o de um caso rebaixado.
- Um caso fechado que é reaberto antes de ter sido contido alguma vez recebe um novo prazo de contenção, contado a partir da reabertura.
- No último quinto de uma meta, o caso está prestes a perdê-la: as pessoas que cuidam dele são avisadas, e avisadas de novo quando a meta é perdida. Veja [Notificações](#notificações).

Onde as metas aparecem:

- O cabeçalho do caso nomeia a próxima meta e quanto tempo falta, ou há quanto tempo está vencida: cinza enquanto há tempo, âmbar no último quinto, vermelho depois de perdida.
- Na **Visão geral** do caso, sob **Tempo até a confirmação** e **Tempo até a contenção**: como o caso está em relação a cada meta, ou quanto passou dela.
- Nas listas da fila: a linha sob a prioridade de cada caso, e uma coluna **Prazo** que você pode ativar e usar para ordenar. Enquanto a coluna está ativada, a linha sob a prioridade não aparece. As listas as mostram só quando alguma prioridade do projeto tem uma meta.

## Campos personalizados, modelos de notas e numeração

Mais três configurações tornam os casos próprios do seu projeto, em **Produtos → Eventos de segurança → Configurações**:

- **Campos personalizados**: os campos que sua equipe preenche em cada caso, como a unidade de negócio a que ele se refere ou o seu ticket em outra ferramenta. Um campo guarda texto, um número, uma data, um sim ou não, uma escolha de uma lista ou um arquivo. A página **Campos personalizados** de um caso, em **Avançado**, lista cada campo com o valor do caso, e **Editar campos** os altera. Nas listas da fila, cada campo é uma coluna que você pode ativar em **Colunas**.
- **Modelos de notas**: texto pronto para as notas que sua equipe escreve caso após caso, como um checklist de contenção ou uma passagem de turno. Nas **Notas privadas** de um caso, o menu **Modelos** do editor coloca um na nota, para editar antes de publicar, e **Gerenciar modelos** abre a lista.
- **Numeração**: o texto antes dos números de caso, `CASE-` em `CASE-42` a menos que você defina o seu, e o número que o próximo caso recebe. Vindo de outra ferramenta? Comece depois do último número de caso dela, para que um número nunca indique dois casos. Um novo prefixo ou início vale só para casos novos, e um início deve ser maior que o maior número usado até agora.

Um Administrador de segurança gerencia os campos personalizados e os modelos de notas, e um Membro de segurança preenche os campos de um caso; no OneUptime Cloud eles exigem o plano Growth ou superior. A numeração é definida por um Proprietário do projeto ou Administrador do projeto, como para incidentes e alertas.

## Notificações

O OneUptime avisa as pessoas sobre sete coisas em um caso. Ninguém precisa configurar nada: um projeto que só clicou em **Ativar o recomendado** fica sabendo dos seus casos High e Crítico por e-mail e push.

| Notificação | Quem é avisado | Por padrão |
| --- | --- | --- |
| Novo caso de segurança | Todos que podem ver os casos do projeto, quando um caso abre ou sobe, na prioridade que escolheram ou acima dela | E-mail e push, para casos High e Crítico |
| Caso de segurança atribuído a mim | A pessoa a quem o caso está atribuído e os membros da equipe a que ele está atribuído | E-mail e push |
| Etapa de playbook aguardando minha aprovação | As pessoas do caso que podem aprovar a etapa: a pessoa a quem ele está atribuído e os membros da equipe dele. Quando nenhuma delas pode aprovar, todos no projeto que podem | E-mail e push |
| Meta de resposta de caso de segurança | As pessoas que cuidam do caso: a pessoa a quem ele está atribuído e os membros da equipe dele. Quando ninguém cuida dele, ou nenhuma dessas pessoas pode vê-lo, as pessoas avisadas sobre casos novos na prioridade dele | E-mail e push |
| Tarefa de caso de segurança atribuída a mim | A pessoa que recebe uma tarefa do caso, a menos que a tenha pegado ela mesma | E-mail e push |
| Etapa de caso de segurança deixou de se sustentar | As pessoas que cuidam do caso, quando uma etapa que o OneUptime viu concluída deixa de se sustentar: a pessoa a quem ele está atribuído e os membros da equipe dele. Quando ninguém cuida dele, ou nenhuma dessas pessoas pode vê-lo, as pessoas avisadas sobre casos novos na prioridade dele | E-mail e push |
| O OneUptime AI entregou um caso de segurança às pessoas | As pessoas que cuidam do caso, quando o OneUptime AI para de trabalhar nele e diz por quê: a pessoa a quem ele está atribuído e os membros da equipe dele. Quando ninguém cuida dele, ou nenhuma dessas pessoas pode vê-lo, as pessoas avisadas sobre casos novos na prioridade dele | E-mail e push |

- Só são avisadas sobre um caso as pessoas que podem vê-lo: Proprietários do projeto, Administradores do projeto e os papéis Administrador de segurança, Membro de segurança e Visualizador de segurança. Um papel limitado a alguns rótulos só é avisado sobre os casos com esses rótulos.
- Ninguém é avisado sobre o que fez: a pessoa que abre um caso manualmente, o atribui ou inicia uma execução não é notificada disso.
- Cada pessoa fica sabendo de um caso uma vez só. Um caso que abre como Medium e depois sobe para Crítico chega, quando sobe, às pessoas que escolheram High ou Crítico, e não de novo às que escolheram Medium, que já souberam dele quando ele abriu.
- O ataque de teste de **Enviar um ataque de teste** abre um caso que não notifica ninguém.
- Com **Deixar o OneUptime AI responder primeiro** ligado, um caso novo abaixo da prioridade escolhida aguarda o OneUptime AI: as pessoas só ficam sabendo dele quando o OneUptime AI precisa delas, na hora e com o motivo. Veja [Deixar o OneUptime AI responder primeiro](/docs/telemetry/security-ai#deixar-o-oneuptime-ai-responder-primeiro).
- Um caso Crítico e uma etapa aguardando aprovação são enviados na hora, nunca retidos em um [resumo de e-mails](/docs/emails/notification-rollup). O mesmo vale para uma meta de resposta prestes a ser perdida, ou perdida, para uma etapa que deixou de se sustentar e para um caso que o OneUptime AI entregou às pessoas.
- Os horários nessas notificações, como o prazo de uma meta de resposta, ficam no seu próprio fuso horário e no formato da hora que você escolheu no [seu perfil](/docs/introduction/your-account#editar-seus-dados).
- A **Linha do tempo** do caso diz quem foi avisado, e quando.

### Escolha sobre o que você é avisado

Cada pessoa escolhe por si mesma, em **Configurações do usuário → Configurações de notificação → Segurança**: os canais de cada notificação (e-mail, SMS, chamada, push, Telegram, Slack, Microsoft Teams, Mattermost ou webhook) e, em **Novo caso de segurança**, a prioridade que a notifica:

| Opção | Notifica sobre casos de prioridade |
| --- | --- |
| Somente Crítica | Crítico |
| Alta e acima | Crítico e High (o padrão) |
| Média e acima | Crítico, High e Medium |
| Baixa e acima | Todas as prioridades, menos Informativos |
| Todos os casos | Todas as prioridades |

As escolhas seguem as prioridades de caso do projeto, com os próprios nomes: estas são as de um projeto novo.

Mensagens de WhatsApp não são enviadas para casos de segurança. Uma notificação push abre o caso no app OneUptime On-Call (1.7.0 ou posterior), onde você pode aprovar ou rejeitar uma etapa de playbook em espera, assumir o caso e fechá-lo. O link dela abre o caso no navegador. Uma notificação push sobre uma etapa que aguarda a sua aprovação abre essa mesma aprovação, com as provas; se alguém a decidiu nesse meio-tempo, o caso diz quem, quando e como a etapa terminou.

Uma etapa que aguarda a sua aprovação chega até você no Slack ou no Microsoft Teams como uma mensagem a partir da qual você pode aprová-la, e o e-mail dela diz o que a etapa vai fazer e por quê: veja [Aprovar pelo Slack e pelo Microsoft Teams](#aprovar-pelo-slack-e-pelo-microsoft-teams).

### Publique em canais do Slack, do Microsoft Teams, do Mattermost e do Matrix

Para publicar em um canal, adicione uma regra em **Produtos → Eventos de segurança → Espaço de trabalho → Slack** (ou **Microsoft Teams**, **Mattermost** ou **Matrix**). Se nenhum estiver conectado, a única entrada da seção é **Conectar um espaço de trabalho**. Uma regra indica os canais em que publicar (e, no Microsoft Teams, os chats) e, se você quiser, os casos a que ela se aplica:

| Condição | Corresponde a |
| --- | --- |
| Prioridade do caso de segurança | Uma das prioridades de caso do projeto, como Crítico ou High |
| Título do caso de segurança, Descrição do caso de segurança | Um texto que o título ou a descrição do caso contém, com que começa ou com que termina |
| Status do caso de segurança | Um dos status de caso do projeto, como Novo ou Fechado |
| Origem do caso de segurança | Detection Rule, Threat Intel, Connected Product, Risco de entidades, Segurança de dados ou Manual |
| Rótulos do caso de segurança | Os rótulos do caso |

Cada notificação, exceto a de uma tarefa, é publicada nos canais de todas as regras a que o caso corresponde naquele momento. Uma regra em que **Prioridade do caso de segurança** contém qualquer um de **Crítico** e **Alto** publica os casos High e Crítico assim que abrem, e um caso Medium quando ele sobe para High. Um caso de segurança nunca ganha um canal próprio.

A etapa **Atualizações** de uma regra escolhe quais destes avisos ela publica: **Novos casos e aumentos de prioridade**, **Atribuições**, **Aprovações pendentes**, **Metas de resposta** e **Entregue às pessoas pelo OneUptime AI**, uma caixa cada em **Escolher atualizações**. **Somente atualizações importantes** publica todos menos as atribuições, para um canal que só deve saber do que alguém precisa resolver. Uma regra salva antes da etapa, e uma regra nova, publica todos os avisos.

## Playbooks

Um playbook é uma lista de etapas que rodam em um caso. Crie um em **Produtos → Eventos de segurança → Playbooks**, a partir de um modelo ou em branco, e adicione as etapas na página dele. Um projeto sem playbooks vê os modelos no lugar de uma lista vazia; assim que há playbooks, **Criar a partir de modelo** na lista os abre, com **Adicionado** nos que o projeto já tem.

### Quando um playbook roda

| Execuções | Quando |
| --- | --- |
| Case Opened | Uma vez, quando um caso é aberto |
| Detection Added | Cada vez que uma nova detecção entra em um caso aberto |
| Classificado como provavelmente malicioso | Uma vez, quando a classificação do OneUptime AI lê o caso como Provavelmente malicioso |
| Manual | Só quando alguém o executa a partir de um caso |

Qualquer playbook habilitado também pode ser executado manualmente, com **Executar playbook** em um caso. Um playbook que roda sozinho pode ser restringido:

- **Para casos de pelo menos**: só casos desta prioridade ou maior.
- **Somente para detecções de**: só quando a detecção por trás do caso veio desta origem.
- **Somente para estas regras de detecção**: só quando ela veio de uma destas regras.

Um playbook desabilitado não roda nem sozinho nem manualmente.

O OneUptime guarda junto com o caso o que ele tem para iniciar. Se o banco de dados não responder ou o servidor reiniciar justo nesse momento, ele tenta de novo por cerca de 40 minutos, e cada playbook ainda assim começa uma só vez. Um playbook que não pôde ser iniciado aparece na **Linha do tempo** do caso: inicie-o com **Executar playbook**.

### Etapas

| Categoria | Etapa | O que faz |
| --- | --- | --- |
| Caso | Atribuir o caso | Atribui o caso a uma pessoa, a uma equipe ou a ambas |
| Caso | Definir a prioridade | Aumenta ou diminui a prioridade do caso |
| Caso | Definir o status | Leva o caso para outro status do projeto, com o veredito que você escolher quando esse status o fecha |
| Caso | Adicionar uma nota | Escreve uma nota no caso, como contexto para o analista |
| Caso | Adicionar rótulos | Marca o caso com rótulos |
| Caso | Adicionar tarefas | Adiciona tarefas à checklist do caso, para uma pessoa ou para quem trabalha no caso |
| Investigação | Verificar as entidades na inteligência de ameaças | Procura cada entidade na sua inteligência de ameaças, e pode aumentar a prioridade quando encontra uma correspondência |
| Investigação | Consultar a atividade das entidades | Conta os eventos de segurança de cada entidade em uma janela recente, e registra isso no caso |
| Investigação | Preservar as evidências | Guarda os eventos por trás das detecções do caso e as gravações de sessão das requisições dele, e registra no caso seus traces e exceções |
| Notificação | Enviar e-mail às pessoas | Envia por e-mail a usuários e equipes um resumo do caso, com um link para ele |
| Notificação | Notificar proprietários de repositórios de dados | Envia por e-mail aos proprietários de cada repositório de dados de que o caso trata um link para o caso |
| Notificação | Publicar no Slack | Publica um resumo do caso em um canal do Slack |
| Notificação | Publicar no Microsoft Teams | Publica um resumo do caso em um canal do Microsoft Teams |
| Notificação | Publicar um anúncio na página de status | Publica um aviso que você escreveu nas páginas de status que escolher |
| Escalonamento | Acionar o plantão | Executa uma política de plantão |
| Escalonamento | Declarar um incidente | Abre um incidente do OneUptime vinculado ao caso |
| Contenção | Suspender o usuário no Okta | Suspende no Okta o usuário de que o caso trata |
| Contenção | Encerrar as sessões do Okta do usuário | Desconecta do Okta o usuário de que o caso trata e revoga os tokens dele |
| Contenção | Conter o host no CrowdStrike | Aplica a contenção de rede ao host de que o caso trata com o CrowdStrike Falcon |
| Contenção | Isolar o dispositivo no Microsoft Defender | Isola o host de que o caso trata com o Microsoft Defender for Endpoint |
| Contenção | Colocar o contêiner em quarentena no NeuVector | Coloca em quarentena no NeuVector o contêiner ou pod Kubernetes de que o caso trata, bloqueando todo o tráfego de rede |
| Contenção | Desativar o usuário no Microsoft Entra ID | Desativa no Microsoft Entra ID a conta do usuário de que o caso trata |
| Contenção | Desconectar o usuário do Microsoft Entra ID | Desconecta do Microsoft Entra ID em todos os lugares o usuário de que o caso trata e revoga os tokens de atualização dele |
| Contenção | Suspender o usuário no Google Workspace | Suspende no Google Workspace o usuário de que o caso trata |
| Contenção | Desconectar o usuário do Google Workspace | Desconecta do Google Workspace o usuário de que o caso trata em todos os navegadores e dispositivos |
| Contenção | Reativar o usuário no Okta | Cancela no Okta a suspensão do usuário de que o caso trata |
| Contenção | Suspender a contenção no CrowdStrike | Retira do host de que o caso trata a contenção de rede do CrowdStrike Falcon |
| Contenção | Liberar o dispositivo no Microsoft Defender | Libera do isolamento no Microsoft Defender for Endpoint o host de que o caso trata |
| Contenção | Liberar o contêiner no NeuVector | Libera da quarentena no NeuVector o contêiner ou pod Kubernetes de que o caso trata |
| Contenção | Ativar o usuário no Microsoft Entra ID | Ativa de novo no Microsoft Entra ID a conta do usuário de que o caso trata |
| Contenção | Reativar o usuário no Google Workspace | Reativa no Google Workspace o usuário de que o caso trata |
| Contenção | Bloquear o acesso público a repositórios de dados | Bloqueia o acesso público a cada bucket ou conta de armazenamento de que o caso trata, pela conexão de nuvem dele |
| Contenção | Revogar o compartilhamento do repositório de dados | Para de compartilhar fora das suas contas os snapshots de cada banco de dados de que o caso trata, pela conexão de nuvem dele |
| Contenção | Bloquear o endereço | Bloqueia ou desafia o endereço de que o caso trata em cada destino que aplica sua lista de bloqueio |
| Contenção | Revogar o bloqueio do endereço | Revoga o bloqueio do endereço de que o caso trata |
| Automação | Enviar um webhook | Envia o caso como JSON para uma URL |
| Automação | Executar um fluxo de trabalho | Inicia um fluxo de trabalho do OneUptime com o caso como entrada |
| Automação | Executar um runbook | Inicia um dos seus runbooks do OneUptime com o caso como entrada |
| Automação | Corrigir o código com IA | Pede ao OneUptime AI um pull request que corrija as exceções lançadas pelas requisições do caso |
| Controle de fluxo | Parar a execução | Encerra a execução ali, como concluída: as etapas seguintes não rodam |

Um playbook tem no máximo 25 etapas. Elas rodam em ordem, cada uma depois que a anterior termina. Cada etapa também pode:

- **Requer aprovação**: parar a execução antes da etapa até que alguém a aprove no caso. As dez etapas que cortam o acesso de alguém sempre param a execução, a menos que um Administrador de segurança desative essa opção. **Run a runbook**, **Post a status page announcement** e as duas etapas de repositório de dados começam com a aprovação ativada, porque executam comandos nos seus sistemas, falam com os seus clientes ou mudam as configurações de uma nuvem; quem adiciona a etapa pode desativá-la.
- **Executar esta etapa**: **Sempre**, ou só depois de resultados de etapas anteriores, como **Verificar as entidades na inteligência de ameaças** encontrar uma entidade sabidamente maliciosa; veja [Ramificar pelo resultado de uma etapa](#ramificar-pelo-resultado-de-uma-etapa).
- **Continuar se falhar**: rodar a próxima etapa mesmo que esta falhe. Desativado, uma etapa com falha interrompe a execução. Fica em **Mais campos**, junto com **Executar esta etapa**.

### Ramificar pelo resultado de uma etapa

**Executar esta etapa** faz uma etapa esperar pelo modo como uma etapa anterior terminou. Cada etapa anterior oferece seus resultados:

| Uma etapa anterior | Seus resultados |
| --- | --- |
| Verificar as entidades na inteligência de ameaças | Encontrou uma entidade sabidamente maliciosa, ou não encontrou nada sabidamente malicioso |
| Consultar a atividade das entidades | Encontrou atividade, ou não encontrou atividade |
| Qualquer outra etapa | Teve sucesso, e falhou quando tem **Continuar se falhar** ativado |

Duas etapas que esperam resultados opostos de uma mesma etapa são um se e um senão: suspender um usuário só quando a inteligência de ameaças o conhece e, senão, adicionar uma tarefa para confirmar o login com ele. Quando a etapa esperada termina de outro jeito, a etapa que espera é pulada, e a execução diz o motivo embaixo dela; o mesmo vale para uma etapa que espera por uma que foi pulada. O cartão de uma etapa diz pelo que ela espera, e uma etapa pela qual outra espera não pode ser movida para baixo dela nem excluída até que essa outra rode de outro jeito. O modelo **Escalonar indicadores maliciosos conhecidos** sobe a prioridade e o status de um caso só quando houve correspondência de inteligência de ameaças, e uma etapa salva com a antiga opção de inteligência de ameaças a mantém como **Somente se uma verificação anterior de inteligência de ameaças encontrou uma entidade sabidamente maliciosa**.

Uma etapa pode esperar até cinco resultados: escolha cada um em **Executar esta etapa**, e **Executar quando** pergunta como lê-los, **Quando todos aconteceram** ou **Quando qualquer um deles aconteceu**. Suspender um usuário só quando a inteligência de ameaças o conhece e a atividade dele foi encontrada, ou acionar o plantão quando qualquer uma das duas consultas encontrou algo. Uma etapa que espera todos os seus resultados não pode esperar dois resultados de uma mesma etapa, como encontrou e não encontrou nada, já que nenhuma execução tem os dois.

### Parar a execução

**Parar a execução**, em **Controle de fluxo**, encerra a execução onde ela está, como concluída: as etapas seguintes são puladas, cada uma dizendo onde a execução parou, e a execução é bem-sucedida. Com **Executar esta etapa**, ela para só depois de um resultado: parar quando a inteligência de ameaças não encontrou nada sabidamente malicioso e, caso contrário, deixar rodar as etapas de contenção abaixo dela. O que você escrever em **Motivo da parada** é informado na linha do tempo do caso quando a execução para ali. Ela não tem nada para aprovar e nunca falha, então não tem **Requer aprovação** nem **Continuar se falhar**, e nenhuma etapa pode esperar por ela. Uma que roda sempre encerra toda execução, então só pode ser a última etapa.

### Enviar um webhook

**Enviar um webhook** envia o caso como JSON para a **URL do webhook** da etapa, assinado para que o destinatário possa verificar que ele veio do OneUptime. Um destinatário cujo certificado ele mesmo assinou, ou que sua própria CA assinou, é recusado até que a etapa confie nele: nada é enviado, e a etapa falha dizendo o que mudar. Em **Mais campos**, cole o certificado que o assinou em **Certificado da CA**: o da CA, ou o do próprio destinatário quando ele é autoassinado. A etapa então verifica o certificado do destinatário com ele, nome do host e datas de validade incluídos, então um servidor que só finge ser o destinatário continua sendo recusado. Ative **Permitir certificados autoassinados** só quando não puder colar um: a etapa então não verifica certificado nenhum, e qualquer pessoa no caminho da rede poderia ler o caso e alterar a resposta. Os dois vêm desativados por padrão, e cada um vale apenas para a requisição desta etapa, nunca para outra etapa, outra requisição do OneUptime ou a conexão com um proxy de saída. Um destinatário com um certificado assim costuma estar na sua própria rede, que um playbook só alcança quando um administrador self-hosted permite endereços de rede privada para webhooks: veja [Webhooks e workflows](/docs/self-hosted/private-network-access#webhooks-e-workflows).

Toda requisição traz `X-OneUptime-Signature`: `sha256=` seguido do HMAC-SHA256 do corpo bruto, em hexadecimal, calculado com o segredo da própria etapa. Você vê esse segredo uma única vez: ao salvar uma nova etapa, ou na primeira vez que abre **Segredo de assinatura** no menu da etapa. Dê-o ao destinatário e faça com que ele confira o cabeçalho antes de confiar em uma requisição: [Webhooks](/docs/notifications/notification-methods#webhooks) mostra a verificação em código. Depois disso, **Segredo de assinatura** diz como o segredo termina, e **Rotacionar segredo** cria um novo, que assina todas as requisições a partir de então. Só quem pode editar o playbook pode abri-lo ou rotacioná-lo.

### Respondendo com o OneUptime

Quatro etapas agem pelo restante do OneUptime, e não por um produto conectado:

- **Run a runbook** inicia um dos seus [runbooks](/docs/runbooks/index) com o caso como entrada, que uma etapa Bash lê como variáveis de ambiente (veja [Chamar o webhook](/docs/runbooks/triggers#chamar-o-webhook)). `ONEUPTIME_INPUT_IP`, `ONEUPTIME_INPUT_USER` e `ONEUPTIME_INPUT_HOST` são o endereço, o usuário e o host de que o caso trata, escolhidos pela mesma regra de uma etapa de contenção, e vazios quando ele não trata de nenhum. `ONEUPTIME_INPUT_IPS`, `ONEUPTIME_INPUT_USERS` e `ONEUPTIME_INPUT_HOSTS` listam em JSON todos os que o caso cita, e `ONEUPTIME_INPUT_CASE_NUMBER`, `ONEUPTIME_INPUT_CASE_TITLE` e `ONEUPTIME_INPUT_CASE_URL` dizem qual é o caso. Um usuário ou host protegido nunca está entre eles. A execução do runbook diz que foi iniciada por **Security playbook**, para o caso.
- **Preserve the evidence** guarda na página **Evidências** do caso o evento mais recente de cada uma das detecções dele, até 100, como está agora, guarda as gravações de sessão das requisições por trás do caso além da retenção delas, e escreve no caso uma nota com links para o trace de cada requisição, cada gravação e cada exceção. Logs e traces não podem ser guardados por mais tempo do que o projeto guarda a telemetria, então exporte antes o que precisar.
- **Post a status page announcement** publica o que você escreveu, exatamente como escreveu, nas páginas de status que escolher. Nada do caso é adicionado. Os assinantes delas só são avisados quando **Notificar assinantes** está ativado.
- **Fix the code with AI** pede ao OneUptime AI, para cada exceção lançada pelas requisições do caso, até três, um pull request que a corrija. Precisa do OneUptime AI ativado, de um repositório com o código conectado pelo GitHub App e de um Runner. Sem eles, a etapa é ignorada e diz o que falta. Cada pull request fica guardado no caso, e a etapa de correção do Plano de resposta lê se ele entrou em produção e se o ataque passou a ser recusado: veja [Como o OneUptime verifica uma etapa](#como-o-oneuptime-verifica-uma-etapa). Em um caso de segurança de dados, ela corrige em vez disso os problemas do caso no código, cada um pedido como **Corrigir com IA** pede: o único pull request que corrige a causa dos problemas que um mesmo erro causou, e para cada outro problema, até cinco, um pull request próprio no repositório onde está o código que declara o seu repositório de dados, ou, para um vazamento na telemetria de um serviço, o único pull request do serviço para os seus vazamentos, no repositório onde eles são escritos. Um repositório de dados criado no console não tem código a corrigir: a etapa o deixa para uma pessoa, e diz por quê. Ela nunca muda um repositório de dados pela sua conexão de nuvem (veja [Problemas com uma só causa](/docs/data-security/checks-and-issues#problemas-com-uma-só-causa)).

### Contenção

As etapas de contenção agem por meio de uma conexão que precisa de mais do que acesso de leitura: uma [conexão de eventos de segurança](/docs/telemetry/security-events#conecte-um-produto-de-segurança) com o produto, ou a [conexão de nuvem](/docs/telemetry/cloud-accounts) do repositório de dados:

| Etapa | Conexão | Precisa de |
| --- | --- | --- |
| Suspender o usuário no Okta, Encerrar as sessões do Okta do usuário, Reativar o usuário no Okta | Okta System Log | Um token de API com permissão para gerenciar usuários |
| Conter o host no CrowdStrike, Suspender a contenção no CrowdStrike | CrowdStrike Falcon | Um cliente de API com o escopo Hosts de gravação |
| Isolar o dispositivo no Microsoft Defender, Liberar o dispositivo no Microsoft Defender | Microsoft Defender XDR | Um app com a permissão Machine.Isolate |
| Colocar o contêiner em quarentena no NeuVector, Liberar o contêiner no NeuVector | NeuVector | Uma URL do controlador e uma chave de API ou conta de usuário com permissão para visualizar e colocar workloads em quarentena |
| Desativar o usuário no Microsoft Entra ID, Desconectar o usuário do Microsoft Entra ID, Ativar o usuário no Microsoft Entra ID | Microsoft Entra ID | Um app com as permissões de aplicativo User.Read.All, User.EnableDisableAccount.All e User.RevokeSessions.All |
| Suspender o usuário no Google Workspace, Desconectar o usuário do Google Workspace, Reativar o usuário no Google Workspace | Google Workspace | Delegação em todo o domínio com os escopos admin.directory.user e admin.directory.user.security, para um administrador que gerencia o usuário |
| Bloquear o acesso público a repositórios de dados, Revogar o compartilhamento do repositório de dados | A conexão de nuvem do repositório | **Resposta de segurança de dados** ativada, e o comando de configuração dela executado de novo |

Uma etapa de usuário ou de host age só nos usuários ou hosts de que o caso trata, nunca em todos os que ele cita:

- O valor pelo qual uma detecção do caso é agrupada, como a conta pela qual uma regra de viagem impossível agrupa, ou o host que o alerta de um produto conectado cita.
- Um usuário ou host do caso que a sua inteligência de ameaças conhece como indicador.

Um caso agrupado por um endereço, como um ataque de força bruta contra a sua VPN, não trata de nenhum dos dois: as etapas de contenção dele são puladas, e a conta tentada e o gateway atingido ficam intactos. Uma etapa age em no máximo 10 usuários ou hosts. Ela encontra cada um no produto pelo nome, e informa na execução o que fez com cada um: feito, já feito, não encontrado, recusado ou protegido. O Microsoft Entra ID encontra um usuário pelo nome de login ou endereço de e-mail, e só muda a conta de um administrador para um app que também tenha a função Privileged Authentication Administrator; o Google Workspace o encontra pelo endereço principal ou por um alias.

**Bloquear o endereço** e **Revogar o bloqueio do endereço** agem pela sua [lista de bloqueio](#lista-de-bloqueio), que os destinos dela aplicam, então não precisam de uma conexão própria. Elas agem nos endereços públicos do caso pelos quais uma detecção o agrupou ou que sua inteligência de ameaças conhece, no máximo 10, nunca em um que as requisições dele apenas alegavam. Um dos seus próprios endereços, como o de um host ou de um balanceador de carga, é protegido e deixado intacto, dizendo o que ele é. O bloqueio de um playbook expira: depois de 24 horas, a menos que a etapa diga 1 hora, 7 dias ou 30 dias. Um bloqueio que nada aplica faz a etapa falhar: "Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall."

As duas etapas de repositório de dados agem nos repositórios de dados de que o caso trata, no máximo 10: os dos problemas da Segurança de dados que ele recebeu, e qualquer um pelo qual uma detecção o agrupou. Elas deixam intacto um repositório marcado como **Público por design**, mudam como um repositório é compartilhado mas nunca os dados dele, e informam na execução o que fizeram com cada repositório (veja [Fechar uma exposição](/docs/data-security/integrations#fechar-uma-exposição)).

#### Entidades protegidas

**Entidades protegidas**, em **Playbooks** no menu, lista os usuários, hosts, contêineres, endereços IP, domínios e arquivos aos quais nenhum playbook aplica contenção e que a lista de bloqueio nunca bloqueia, como contas de acesso de emergência, controladores de domínio, gateways de VPN, endereços de escritório, seus domínios e seus builds. Um valor corresponde sem diferenciar maiúsculas de minúsculas, e `*` representa qualquer sequência de caracteres: `svc-*` protege todas as contas de serviço. Uma entrada de endereço é um endereço ou um intervalo, como `203.0.113.0/24`, que protege todos os endereços dentro dele. Uma entrada de domínio, como `status.acme.com`, nunca é bloqueada, nem um domínio acima dela, cujo bloqueio a bloquearia também; escreva `*.` antes de um domínio, como `*.acme.com`, para proteger também cada nome abaixo dele. Uma entrada de hash de arquivo, MD5, SHA-1 ou SHA-256, protege esse arquivo: liste os hashes do software que você distribui. Uma etapa informa um usuário ou host protegido como protegido e o deixa intacto. Os Administradores de segurança mantêm a lista.

#### Aprovação

As dez etapas que cortam o acesso de alguém aguardam aprovação. Só um Administrador de segurança pode desativar **Requer aprovação** em uma delas, e o OneUptime registra quem fez isso. A aprovação lista em **Agir sobre** os usuários ou hosts em que a etapa agiria, todos marcados: desmarque os que ela deve deixar intactos. Os protegidos não são oferecidos. Quem iniciou uma execução não pode aprovar as etapas dela: outra pessoa faz isso, mas quem a iniciou ainda pode rejeitá-las.

#### Aprovar pelo Slack e pelo Microsoft Teams

Uma etapa que aguarda aprovação é uma mensagem com **Aprovar**, **Rejeitar** e **Abrir caso**; quando ela age sobre mais de um usuário ou host, também permite aprovar só alguns deles. Ela vai para os canais e chats de cada regra de casos de segurança cujas **Atualizações** publicam **Aprovações pendentes**, e para cada aprovador que escolheu Slack ou Microsoft Teams para **Etapa de playbook aguardando minha aprovação**, no idioma da conta dele. Ela diz o que a etapa vai fazer e por qual conexão, cada usuário ou host sobre o qual age e por quê, os protegidos que deixa de lado, quem ou o que pediu, as provas por trás do caso (até onde chegaram as requisições por trás dele, o que a threat intel sabe, que nada sobre o que ela age está protegido) e se ela pode ser desfeita. O e-mail que pede a aprovação diz o mesmo; o botão dele abre a aprovação no caso e nunca decide nada, já que os scanners de e-mail seguem links.

- Ao aprovar só alguns, aparecem os usuários ou hosts sobre os quais a etapa agiria, todos marcados: desmarque os que ela deve deixar de lado. Pelo menos um fica, ou rejeite a etapa em vez disso.
- Apertar um botão decide como você, pela conta do Slack ou do Microsoft Teams que você conectou ao OneUptime. Se ainda não conectou, você é solicitado a conectar e depois apertar de novo. Você precisa de uma função que possa executar playbooks e de poder ver o caso; quem iniciou a execução não pode aprová-la, mas pode rejeitá-la. Uma recusa diz o motivo: no Slack, só você a vê.
- O OneUptime verifica que cada toque veio do Slack ou do Microsoft Teams e decide uma única vez: um toque repetido, reenviado ou feito numa mensagem sobre outra etapa não decide nada, e um toque depois que alguém decidiu diz quem e quando.
- Assim que alguém decide, no Slack, no Microsoft Teams, no caso ou no app, cada cópia da mensagem diz quem a aprovou ou rejeitou e quando, depois como a etapa terminou e o que aconteceu com cada usuário ou host, sem outros botões além de **Abrir caso**. A decisão fica guardada na linha do tempo do caso, dizendo que veio do Slack ou do Microsoft Teams, e no registro de auditoria do projeto.

O Mattermost recebe a aprovação como texto, sem botões.

#### Desfazer

As etapas de reversão agem nos usuários ou hosts de que o caso trata, como as etapas que elas revertem. Depois que a execução parar, um usuário, host ou contêiner contido também tem um botão próprio na etapa dele: **Reativar**, **Suspender a contenção**, **Liberar**, **Ativar** ou **Revogar**. Uma desconexão não pode ser desfeita. Cada reversão fica guardada na linha do tempo do caso e no registro de auditoria do projeto. No app OneUptime On-Call, o caso lista o que os playbooks dele contiveram, e cada um pode ser desfeito por lá.

### Lista de bloqueio

**Lista de bloqueio**, em **Playbooks** no menu, lista o que seu projeto bloqueia, em uma aba por tipo, **Endereços**, **Domínios e URLs** e **Arquivos**: por quê, até quando, o caso de cada um e quem ou o que o adicionou. **Bloquear endereço** bloqueia um endereço ou um intervalo por 24 horas, a menos que você escolha 1 hora, 7 dias ou 30 dias. Somente um Administrador de segurança, um Administrador do projeto ou um Proprietário do projeto pode manter um bloqueio até que alguém o revogue, ou bloquear um intervalo mais amplo que um /24 (um /48 no IPv6), e ninguém bloqueia um intervalo mais amplo que um /8 (um /16 no IPv6). **Revogar** encerra um bloqueio, em uma linha ou em várias de uma vez, e **Prorrogar** muda o fim dele. Uma rede inteira desafiada pelo seu ASN em **Campanhas** também aparece em **Endereços**.

**Bloquear domínio ou URL** e **Bloquear arquivo** bloqueiam em cada máquina, por uma conexão do [Microsoft Defender](/docs/integrations/microsoft-defender-xdr) ou do [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) com o bloqueio ativado: um domínio com cada nome abaixo dele, uma URL, ou um arquivo pelo hash MD5, SHA-1 ou SHA-256, que também vai para a quarentena, a menos que você desative **Colocar em quarentena**. Um domínio ou uma URL é bloqueado por 7 dias e um arquivo por 30, a menos que você escolha outra coisa. **Bloquear também em cada máquina**, em **Bloquear endereço**, bloqueia um endereço na borda e em cada máquina, para um servidor de comando e controle que suas máquinas contatam. Um bloqueio que nada do que você conectou consegue aplicar é recusado, dizendo o que ativar.

Os endereços do seu próprio projeto nunca são bloqueados: as entradas de **Entidades protegidas**, seus hosts, nós do Kubernetes, recursos de nuvem, dispositivos de rede e endpoints, seus nomes de endereço e sondas, as sondas do OneUptime Cloud, os intervalos que não estão na internet e a rede de borda na frente do seu app. Também nunca são bloqueados os front-ends e as verificações de integridade do Google Cloud, como `35.191.0.0/16` e `130.211.0.0/22`, a partir dos quais ninguém além do Google se conecta: bloquear um deles cortaria os visitantes de um balanceador de carga do Google Cloud na frente do seu app e faria suas verificações de integridade falharem, tenha você conectado ou não o projeto do Google Cloud dele. Também nunca são bloqueados os seus **Proxies confiáveis**, em que o OneUptime confia como nos endereços do seu próprio projeto: bloquear um deles cortaria todos aqueles cujo tráfego ele encaminha. Um bloqueio que atingiria um deles é recusado, dizendo o que é o endereço, e **Entidades protegidas** os lista em **Proteção automática**. Os próprios domínios dele também nunca são bloqueados: os do OneUptime, do Microsoft Defender e do CrowdStrike Falcon, os hosts que seus monitores verificam, os domínios das suas páginas de status, seus domínios verificados e os nomes DNS e zonas dos seus recursos de nuvem, nem o hash de um arquivo vazio. Um bloqueio de um deles é recusado da mesma forma. Quando o OneUptime não consegue dizer se um endereço, um domínio ou um arquivo está protegido, ele não o bloqueia.

**Aplicado por** mostra cada lugar onde um bloqueio é aplicado e se ele se mantém ali. Um firewall ou um proxy o aplica lendo um [feed da lista de bloqueio](/docs/telemetry/blocklist-feeds), uma URL secreta que ele obtém a cada poucos minutos. O AWS WAF o aplica nas web ACLs que você escolher, depois de ativado para uma conexão de nuvem da AWS: [Bloquear endereços no AWS WAF](/docs/telemetry/cloud-aws-waf-blocklist). O Azure WAF e o Cloud Armor o aplicam nas políticas que você escolher, depois de ativado para uma conexão de nuvem do Azure ou do Google Cloud: [Bloquear endereços no Azure WAF](/docs/telemetry/cloud-azure-waf-blocklist) e [Bloquear endereços no Cloud Armor](/docs/telemetry/cloud-armor-blocklist). Os bouncers do CrowdSec aplicam o bloqueio aos endereços e intervalos da lista de bloqueio, depois que você ativar **Bloquear endereços com o CrowdSec** para uma conexão do [CrowdSec](/docs/integrations/crowdsec). Enquanto nada aplica a lista de bloqueio, a página avisa, e um bloqueio é registrado, mas não bloqueia nada. Cada bloqueio, revogação e expiração fica guardado no registro de auditoria do projeto e, quando há um caso, na linha do tempo do caso. Um bloqueio do endereço de um caso também aparece no **Plano de resposta** dele, onde **Revogar** o encerra. Em [Campanhas](/docs/telemetry/security-events#campaigns), **Bloquear endereço** em uma linha bloqueia o endereço dessa campanha, **Bloquear endereços** bloqueia as linhas que você selecionar, e **Desafiar esta rede** desafia a rede de onde vem um atacante que troca de endereço. Para bloquear scanners e adivinhação de senhas assim que são detectados, antes que alguém faça a triagem do caso, ative uma política de [resposta automática](/docs/telemetry/security-automatic-response).

### Mensagens

Uma nota, um e-mail, uma publicação no Slack e uma publicação no Teams podem usar os valores do caso:

| Marcador | Vira |
| --- | --- |
| `{{case.number}}` | O número do caso, como CASE-42 |
| `{{case.title}}` | O título do caso |
| `{{case.priority}}` | A prioridade do caso, como o seu projeto a chama, por exemplo High |
| `{{case.status}}` | O status do caso, como o seu projeto o chama, por exemplo Investigating |
| `{{case.assignee}}` | A quem o caso está atribuído |
| `{{case.url}}` | Um link para o caso no OneUptime |
| `{{case.entities}}` | Os usuários, hosts e endereços de que o caso trata |
| `{{case.detections}}` | Quantas detecções o caso contém |

Um e-mail ou uma publicação sem mensagem própria envia um resumo do caso.

### Execuções e aprovações

Cada execução aparece no caso dela e em **Produtos → Eventos de segurança → Playbooks → Execuções**, etapa por etapa:

| Status da execução | Significado |
| --- | --- |
| Queued | Aguardando um worker |
| Em execução | Executando as etapas dela |
| Waiting for Approval | Parada antes de uma etapa que precisa de aprovação |
| Aguardando o OneUptime AI | Parada antes de uma etapa **Acionar o plantão** enquanto o [OneUptime AI responde primeiro](/docs/telemetry/security-ai#deixar-o-oneuptime-ai-responder-primeiro) ao caso dela |
| Bem-sucedido | Todas as etapas rodaram, ou foram puladas, ou uma etapa **Parar a execução** a encerrou |
| Falhou | Uma etapa falhou e a execução parou |
| Cancelado | Alguém a cancelou, ou rejeitou uma etapa |

Uma etapa aguardando aprovação mostra **Aprovar** e **Rejeitar** na execução, com um comentário opcional. Aprovar faz a execução seguir a partir dessa etapa; rejeitar a encerra. A decisão, quem a tomou e o comentário que deixou ficam guardados na etapa, na linha do tempo do caso e no registro de auditoria do projeto. A página **Aprovações**, em **Playbooks** no menu, lista as execuções que aguardam uma decisão e as conta; **Execuções** lista todas as execuções. Em **Execuções**, na página de um playbook e em **Playbooks** de um caso, cada execução é uma linha que diz até onde chegou, ou a etapa em que parou; **Mostrar etapas** abre as etapas dela. Uma execução aguardando aprovação se abre sozinha, assim como a execução mais recente de um caso.

Uma execução que deixa de receber sinais do worker dela, depois de uma reinicialização, por exemplo, é retomada: uma execução na fila volta para a fila depois de 2 minutos, e uma execução que não dá sinal por 30 minutos é marcada como falha.

## A visão geral

**Produtos → Eventos de segurança → Visão geral** é onde o produto abre:

- Os casos abertos atribuídos a você, os casos abertos que ninguém assumiu, e as etapas de playbooks aguardando aprovação, cada um abrindo a página que os lista.
- **Tempo médio para reconhecer**, **Tempo médio para conter** e **Tempo médio para fechar**, sobre os casos abertos nos últimos 30 dias: da abertura de um caso até alguém assumi-lo (atribuindo-o a uma pessoa, ou levando-o para um status que conta como reconhecido), até um status que conta como contido e até um que conta como fechado. Um caso que ainda está esperando não entra na média.
- Os casos abertos a cada dia, nos últimos 30 dias, por prioridade, e as detecções geradas a cada dia, nos últimos 14 dias, por origem.
- Os casos abertos por prioridade e por status, as entidades de maior risco pela sua pontuação de risco, as detecções que mais dispararam, as táticas ATT&CK por trás dos casos e os vereditos dos últimos 30 dias.

Acima, uma faixa mostra como a segurança está configurada: suas origens, detecções, casos e playbooks, cada um com seus números, e abaixo dela cada regra recomendada que seu projeto ainda não tem, com **Ativar**. Um projeto que ainda não a configurou vê ali **Ativar o recomendado** e **Enviar um ataque de teste**; consulte [Primeiros passos com a segurança](/docs/telemetry/security-getting-started). Quando nada precisa de ninguém, a página diz **Tudo tranquilo**, e os gráficos aparecem assim que há algo para mostrar.

## Encontrar ameaças

- **Risco de entidades** classifica os usuários, hosts e endereços pela sua pontuação de risco, primeiro os de maior risco, e **Entidades de maior risco** na visão geral mostra o topo dessa mesma lista. Selecione uma entidade para ver por que ela é de risco. Abaixo da lista, **Pesquisar uma entidade** procura qualquer valor em 30 dias de eventos, também um domínio ou um hash de arquivo, e o abre em **Correlacionar**.
- **Biblioteca de regras** tem regras de detecção prontas, para ameaças de identidade, endpoint, nuvem, rede, web e Kubernetes. Cada uma é uma regra Sigma escrita para os campos para os quais toda origem conectada é normalizada. A linha de cada uma diz o que ela encontra, as táticas e técnicas do MITRE ATT&CK a que está associada, os eventos que ela lê e se algum chegou nos últimos 7 dias (**Recebidos** ou **Não recebidos**), e a sua gravidade. Filtre a lista por categoria, pelos dados que as regras leem e por já tê-las adicionado ou não, ou pesquise nela por nome, técnica do ATT&CK ou gravidade; o endereço da página guarda os filtros. Selecione uma regra para ver os detalhes: como começar a enviar os eventos que ela lê, como ela é executada e a sua regra Sigma. **Adicionar** a cria como uma regra de detecção sua, ativada e abrindo casos em vez de alertas; altere-a em **Regras de detecção** como qualquer outra. As regras marcadas como **Recomendados** encontram ameaças em dados que o OneUptime já tem, e um botão adiciona as que você ainda não tem.
- **Cobertura ATT&CK** lista as táticas do MITRE ATT&CK, cada uma com quantas das suas técnicas as suas regras habilitadas cobrem e para quantas mais a **Biblioteca de regras** tem regras. Abra uma tática para ver as técnicas dela, ou mude para **Matriz ATT&CK** para ver a matriz inteira. Selecione uma técnica para ver as regras da biblioteca que a cobrem e abrir a **Biblioteca de regras** nelas.

## Automatizar

- **Fluxos de trabalho**: criar, atualizar ou excluir um caso ou uma nota pode iniciar um fluxo de trabalho. Uma etapa **Executar um fluxo de trabalho** inicia um fluxo de trabalho cujo gatilho é um webhook.
- **API**: casos, notas, tarefas, evidências, detecções, playbooks, execuções, entidades protegidas, bloqueios e as prioridades e status de caso têm a mesma API REST que o resto do OneUptime, em `/security-case`, `/security-case-note`, `/security-case-task`, `/security-case-evidence`, `/security-detection`, `/security-playbook`, `/security-playbook-run`, `/security-protected-entity`, `/security-block`, `/security-case-priority` e `/security-case-status`. Veja [Referência da API](/docs/api-reference/api-reference).
- Agentes de IA: o servidor MCP tem ferramentas para casos, notas, tarefas, evidências, detecções, playbooks e as prioridades e status de caso. Veja [Servidor MCP](/docs/ai/mcp-server).
- Terraform: os recursos `oneuptime_security_case_priority` e `oneuptime_security_case_status` mantêm como código as prioridades e os status de um projeto.

## Solução de problemas

:::details Uma regra corresponde, mas nenhum caso abre
Confira **Abrir um caso ao corresponder** na etapa **Ao corresponder** da regra. Uma detecção sobre uma entidade que já tem um caso aberto entra nesse caso em vez de abrir outro: procure-a em **Detecções** no caso aberto.
:::

:::details Ninguém foi avisado sobre um caso
Veja a **Linha do tempo** do caso, que diz quem foi notificado. Uma notificação **Novo caso de segurança** vai para as pessoas cuja prioridade escolhida o caso alcança, então um caso Medium não notifica ninguém que manteve o padrão, **Alta e acima**. Confira se as pessoas que deveriam ser avisadas podem ver casos de segurança (um papel de segurança, ou Proprietário do projeto ou Administrador do projeto) e se a notificação está ativada para elas em **Configurações do usuário → Configurações de notificação → Segurança**.
:::

:::details Um caso não mostra nenhum prazo
A prioridade dele não tem meta de resposta, ou só ganhou uma depois que o caso abriu: os prazos de um caso são definidos quando ele abre. O caso do ataque de teste não tem nenhum. Veja [Metas de resposta](#metas-de-resposta).
:::

:::details Uma etapa diz "O OneUptime não consegue dizer"
A etapa diz por quê, ao lado dela. Na maioria das vezes, o seu app não envia ao OneUptime traços nem registros, os traços dele não trazem o endereço do cliente, ou o projeto não tem conexão com o produto que tem a conta ou o host. Veja [Como o OneUptime verifica uma etapa](#como-o-oneuptime-verifica-uma-etapa).
:::

:::details Um playbook não rodou
Veja primeiro a **Linha do tempo** do caso: um playbook que o OneUptime não conseguiu iniciar aparece ali, e você o inicia com **Executar playbook**. Confira se ele está habilitado, se a configuração **Gatilho** dele é a certa (Case Opened roda uma vez, quando um caso abre) e se o caso atende às configurações **Para casos de pelo menos**, **Somente para detecções de** e **Somente para estas regras de detecção** dele. Um caso aberto manualmente não tem detecção, então um playbook limitado a uma origem ou a regras não roda nele.
:::

:::details Uma etapa de contenção falhou
Abra a execução no caso: a etapa diz, para cada usuário ou host, se o produto o recusou, não o encontrou ou não pôde ser alcançado. Confira se a credencial da conexão pode fazer a alteração, e use **Testar conexão** na linha dela.
:::

:::details Uma etapa de contenção foi pulada
O caso não trata de nenhum usuário ou host, só de um endereço, por exemplo, ou todos os usuários ou hosts de que ele trata estão protegidos. Abra a execução no caso: a etapa diz qual dos dois.
:::

:::details Uma etapa que só roda depois de outra foi pulada
A etapa pela qual ela espera terminou de outro jeito, ou foi pulada também: não encontrou nada sabidamente malicioso, por exemplo, quando a etapa espera uma entidade sabidamente maliciosa. Abra a execução no caso: a etapa pulada diz por qual etapa esperava, e por qual resultado. Para mudar isso, edite a etapa e abra **Mais campos**.
:::

:::details Uma execução terminou antes das últimas etapas
Uma etapa **Parar a execução** rodou: o resultado pelo qual ela espera veio, ou ela roda sempre. Abra a execução no caso: as etapas seguintes dizem onde a execução parou, e a etapa de parada diz por quê, se você deu um motivo a ela. Para mudar quando ela para, edite a etapa e abra **Mais campos**.
:::

:::details Um status ou uma prioridade não pode ser excluído nem arquivado
Um predefinido pode ser renomeado e mudar de cor, mas nunca ser excluído nem arquivado: o **Arquivar** dele fica bloqueado, com o motivo. Um seu não pode ser excluído enquanto houver casos com ele ou um playbook que parta dele: mova os casos para outro antes, ou arquive-o.
:::

## Próximos passos

:::cards
- [Eventos de segurança](/docs/telemetry/security-events): Envie eventos, escreva regras de detecção e conecte produtos de segurança.
- [Inteligência de ameaças](/docs/telemetry/threat-intelligence): Compare os seus eventos com feeds STIX/TAXII.
- [OneUptime AI na segurança](/docs/telemetry/security-ai): Classificar casos, escrever rascunhos de regras de detecção e perguntar sobre segurança, com IA.
- [Referência de permissões](/docs/permissions/reference): Os papéis de segurança, e o que cada um pode fazer.
:::
