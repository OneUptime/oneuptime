# Usuários, equipes e permissões

Tudo no OneUptime vive dentro de um **projeto**. Quem pode fazer o quê nesse projeto se resume a três coisas: os **usuários** que estão nele, as **equipes** a que esses usuários pertencem e as **permissões** concedidas a essas equipes.

> [!IMPORTANT]
> **Usuários nunca têm permissões diretamente.** O acesso de um usuário é a união das permissões de todas as equipes a que ele pertence nesse projeto. Se você quer mudar o que alguém pode fazer, mude a participação dele em uma equipe ou mude as permissões dessa equipe.

Os **proprietários** são outra ideia. Um proprietário é quem responde por um recurso específico — um monitor, um incidente, um painel. Os proprietários são notificados sobre os seus recursos, e as permissões podem, se você quiser, ser restringidas a «apenas o que é meu».

## Como o acesso funciona

```mermaid title="Como uma pessoa e uma chave de API recebem acesso"
flowchart TB
    User["Um usuário<br/>(uma conta)"]
    subgraph Project["Um projeto"]
        direction TB
        Key["Uma chave<br/>de API"]
        Team["Equipe"]
        Allow["Permissões<br/>concedidas,<br/>cada uma com<br/>um escopo:<br/>Todos,<br/>Próprios<br/>ou Rótulos"]
        Block["Permissões<br/>bloqueadas,<br/>que sempre<br/>vencem"]
        KeyRules["As permissões<br/>concedidas<br/>e bloqueadas<br/>da chave"]
        Resources["Monitores,<br/>incidentes,<br/>páginas de<br/>status e mais"]
    end
    User -->|"membro de"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"alcançam"| Resources
    KeyRules -->|"alcançam"| Resources
    Block -.->|"retiram"| Resources
    Allow ~~~ Block
```

| Conceito | O que é |
| --- | --- |
| Usuário | Uma única conta do OneUptime. Um login, qualquer número de projetos. |
| Projeto | O limite do locatário. Monitores, incidentes, equipes e dados pertencem a exatamente um projeto. |
| Equipe | Um grupo com nome dentro de um projeto que carrega permissões. |
| Membro da equipe | Um usuário que foi convidado para uma equipe e aceitou. |
| Permissão | Uma capacidade única, por ex. `CreateProjectMonitor`, ou uma função que agrupa muitas, por ex. `MonitorAdmin`. |
| Função personalizada | Um conjunto de permissões que você nomeia uma vez e dá a equipes e chaves de API. |
| Escopo | Até onde vai uma permissão concedida: todos os recursos, só os próprios ou só os rotulados. |
| Proprietário | Um usuário ou equipe marcado como responsável por um recurso específico. |
| Rótulo | Uma marca que você coloca nos recursos, usada para restringir permissões e para organizar. |

## Usuários

Uma conta de usuário é global para a instância do OneUptime — o mesmo login funciona em todos os projetos para os quais o usuário foi convidado.

Um usuário está «em» um projeto quando é membro de **pelo menos uma equipe** nele. Não existe uma etapa separada de «adicionar usuário ao projeto»: convidar alguém para um projeto é convidá-lo para uma equipe.

:::steps
1. Abra **Usuários** no menu **Produtos**, em **Configurações**, e clique em **Convidar Usuário**. A lista mostra todas as pessoas do projeto e o status do convite delas.
2. Digite o **E-mail** da pessoa. Quem ainda não tem uma conta do OneUptime também precisa informar um **Nome**.
3. Escolha a **Equipe** dela, que decide o que ela pode fazer, e clique em **Convidar**.
4. A pessoa aceita pelo sino no canto superior direito, em **Convites do projeto**, e a partir daí faz parte do projeto.
:::

- Convites criam um membro de equipe pendente. O usuário só conta como membro do projeto — e só ganha qualquer permissão — **depois de aceitar o convite.** Em um servidor auto-hospedado que [adiciona pessoas sem convite](/docs/permissions/inviting-people#adicionar-pessoas-sem-convite), ele conta como tal na hora.
- **Convidar Usuário** começa na equipe de membros do projeto: a equipe que tem `ProjectMember` para o projeto inteiro, que é **Members** a menos que você a tenha renomeado. Escolha outra equipe para dar à pessoa mais ou menos acesso. Nada vem escolhido quando você mesmo não poderia convidar para essa equipe — convidar alguém repassa as permissões da equipe, e você só pode repassar permissões que tem — ou quando o projeto não tem uma equipe assim. O painel de administração começa na mesma equipe sempre que um administrador da instância adiciona alguém a um projeto: **Convidar Usuário** em um projeto, **Adicionar ao projeto** em um usuário e em vários usuários de uma vez, e os projetos ligados a um [provedor de SSO global](/docs/identity/global-sso).
- Remover um usuário de todas as equipes de um projeto retira o acesso dele a esse projeto, a partir da próxima requisição dele — inclusive enquanto ele está conectado. A conta e os outros projetos dele não são afetados. Ele sai das escalas de plantão, das regras de escalonamento e das substituições do projeto, dos papéis dos incidentes e episódios abertos e dos proprietários dos recursos; os incidentes resolvidos guardam o registro de quem foi proprietário deles e os conduziu.
- Em uma instalação auto-hospedada, remover o acesso de administrador principal de alguém no Admin Dashboard o retira a partir da próxima requisição dessa pessoa — inclusive enquanto ela está conectada. Ela continua conectada e mantém os projetos dos quais é membro.
- Quem sai de um projeto deixa de receber as notificações dele. Os próprios métodos, regras e configurações de notificação da pessoa para o projeto são removidos com a última equipe — e-mail, SMS, chamada, WhatsApp, Telegram, push, webhook, Slack e Microsoft Teams, o resumo por e-mail e o e-mail ainda não enviado, o número para chamadas recebidas e os lembretes de plantão —, então quem volta começa com os padrões. O que ainda a menciona, como o usuário para quem uma regra de chamadas recebidas liga ou um responsável mantido em um incidente resolvido, não a notifica mais: nada é enviado em nome de um projeto a quem não é membro dele, e um convite pendente ainda não é participação. Esses lugares mostram **Não é mais membro** ao lado do nome, para que você coloque outra pessoa. Quem foi convidado e ainda não aceitou mostra **Convite ainda não aceito** no lugar. Se uma substituição encaminha os chamados de alguém para uma pessoa que saiu, quem é chamado é a pessoa que ela cobre. Sair também desconecta os clientes MCP que a pessoa conectou ao projeto, e o link pessoal do calendário de plantão dela passa a mostrar um calendário vazio. No OneUptime Cloud, quem volta pelo login único (SSO) do projeto confirma-o novamente pelo e-mail.
- Se o seu projeto exige SSO e um usuário ainda não se autenticou pelo provedor de identidade, ele é tratado como usuário SSO não autorizado e não vê nada até fazê-lo. Veja [SSO](/docs/identity/sso).
- Com o SCIM configurado, o provedor de identidade pode criar, atualizar e remover usuários e suas participações em equipes automaticamente. Veja [SCIM](/docs/identity/scim).

## Equipes

As equipes são o caminho pelo qual as permissões chegam às pessoas. Todo projeto novo começa com três:

| Equipe | Permissão que tem | Editável |
| --- | --- | --- |
| Owners | `ProjectOwner` | Não. Sempre tem pelo menos um membro. |
| Admin | `ProjectAdmin` | Não |
| Members | `ProjectMember` | Sim — esta é um ponto de partida, altere à vontade |

As equipes **Owners** e **Admin** são bloqueadas de propósito: suas permissões não podem ser editadas e as equipes não podem ser excluídas nem renomeadas. É isso que impede um projeto de se trancar do lado de fora por acidente. A equipe Owners precisa manter sempre pelo menos um membro.

`ProjectOwner` é o nível de acesso mais alto: faturamento, exclusão do projeto e tudo o que um administrador pode fazer. `ProjectAdmin` cobre tudo, exceto o faturamento e a exclusão do projeto.

Ligar ou desligar SMS, chamadas telefônicas, WhatsApp ou Telegram para o projeto conta como faturamento, porque cada mensagem custa dinheiro. Somente `ProjectOwner`, a função `BillingAdmin` (**Administrador de cobrança**) e a permissão `ManageProjectBilling` (**Manage Billing**) podem alterar essas chaves, em **Configurações do projeto > Notificações > Canais de notificação** — não `ProjectAdmin`.

Adicionar valores aos saldos pré-pagos do projeto também conta como faturamento. No OneUptime Cloud, SMS, chamadas telefônicas, WhatsApp e Telegram são pagos pelo saldo em **Configurações do projeto > Notificações > Canais de notificação**, e a IA pelos créditos de IA em **Configurações do projeto > IA > Créditos de IA**. Somente um Proprietário do projeto ou alguém com **Manage Billing** pode adicionar valores a eles ou alterar a **Recarga automática** deles — um Administrador do projeto não pode. Uma mensagem sobre um saldo que está acabando diz quem pode adicionar um valor a ele, e só essas pessoas recebem um botão **Adicionar ao saldo** que funciona ou um link para a página.

Crie quantas equipes adicionais quiser — «Plantão de Frontend», «Suporte», «Auditores somente leitura» — e dê a cada uma as permissões de que ela precisa. No OneUptime Cloud, criar uma equipe e alterar as permissões dela exige o plano Scale.

**Criar uma equipe** pede um nome e o **Acesso** dela, ou seja, o que os membros da equipe podem fazer:

| Acesso | O que os membros da equipe podem fazer |
| --- | --- |
| Administrador do projeto | Criar, alterar e excluir qualquer coisa no projeto, incluindo as configurações dele. Não o faturamento, nem excluir o projeto. |
| Membro do projeto | Criar, alterar e excluir monitores, incidentes, páginas de status e os outros recursos do projeto. |
| Visualizador | Ler tudo no projeto e não alterar nada. |
| Escolher as permissões depois | Nada ainda. Escolhido de início. |

:::steps
1. Abra **Equipes** no menu **Produtos**, em **Configurações**, e clique em **Criar equipe**.
2. Digite o **Nome** da equipe e escolha o **Acesso** dela. Um nome que outra equipe do projeto já tem é recusado, sem diferenciar maiúsculas de minúsculas nem espaços, para que todo seletor de equipes distinga as equipes. A descrição fica em **Mais campos**.
3. Crie a equipe. Uma equipe com uma função abre na página **Membros** dela, pronta para você convidar pessoas; com **Escolher as permissões depois**, ela abre na página **Permissões** dela, onde você adiciona uma função mais restrita, como `IncidentMember`, ou permissões avulsas.
:::

A função que você escolher se torna a primeira permissão da equipe, para todos os recursos do projeto, assim que a equipe existe — exatamente como se você a tivesse adicionado com **Adicionar função** na página Permissões da equipe. Só são oferecidas as funções que você mesmo tem, porque todos que você convidar para a equipe recebem as permissões dela, e quem pode criar equipes mas não alterar o que elas podem fazer não é consultado. Se a função não puder ser adicionada, a equipe é criada mesmo assim e um aviso acima da lista leva até ela.

Onde encontrar: abra uma equipe em **Equipes** para chegar a **Membros** e **Permissões**; as funções personalizadas dela e **Bloquear permissões** ficam em **Mais configurações**, no fim da página Permissões, cujo cabeçalho recolhido mostra quantas de cada a equipe tem. A lista **Equipes** marca com **Mesmo nome que outra equipe** uma equipe que tem o mesmo nome que outra equipe, de antes de os nomes precisarem ser diferentes, e diz quantas são: compare os membros delas e depois renomeie uma com **Renomear** na linha dela.

A página de uma equipe tem um cartão **Usado por**: as políticas de plantão cujas regras de escalonamento acionam a equipe, e tudo o que a equipe possui, de monitores e páginas de status a SLOs, painéis, infraestrutura e incidentes. Excluir uma equipe, em sua página ou pela lista, diz isso primeiro: suas políticas deixam de acionar seus membros, e ela deixa de possuí-los. O que você não pode abrir é contado, não nomeado.

## Permissões

Uma permissão é uma capacidade única. Há duas formas de distribuí-las, e as duas ficam na aba **Permissões** da equipe.

### Funções

Uma função agrupa uma área inteira do produto em um de três níveis:

- **Admin** — o que o Member faz, mais a configuração própria da área, como as severidades e os estados de incidentes e alertas, os status de monitor e os estados de manutenção.
- **Member** — o trabalho do dia a dia: criar, alterar e excluir os recursos da área, com suas notas, proprietários e modelos. Para páginas de status e plantão, o Member faz tudo o que o Admin faz.
- **Viewer** — somente leitura.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` e assim por diante. As funções são o que você quer quase sempre — elas continuam corretas à medida que o OneUptime adiciona recursos, porque uma nova tabela ligada a monitores é adicionada às funções de monitor existentes em vez de exigir uma nova concessão sua.

**Adicionar função** pergunta primeiro até onde a função chega. **Todo o projeto** lista as quatro funções que alcançam o projeto inteiro — Proprietário do projeto, Administrador do projeto, Membro do projeto e Visualizador — cada uma com uma linha sobre para que serve. **Uma área** lista as áreas, cada uma com o ícone do seu produto: escolha uma e depois o nível. **Pesquisar funções** encontra qualquer função pelo nome, pela área ou pelo que ela faz.

Fluxos de trabalho e runbooks são a exceção. Ambos executam código no seu projeto — um fluxo de trabalho as suas etapas, um runbook os seus scripts nos seus Runners —, então `WorkflowMember` abre os fluxos de trabalho e suas execuções e os executa manualmente, e `RunbookMember` abre os runbooks e suas execuções e os executa: inicia uma execução, conclui ou pula suas etapas e a cancela. Nenhum dos dois cria, altera ou exclui o que executa; `WorkflowAdmin` e `RunbookAdmin` os constroem. Uma função só executa os runbooks que o seu escopo alcança, então um `RunbookMember` limitado a alguns rótulos executa os runbooks que os carregam. Veja [Permissões dos fluxos de trabalho](/docs/workflows/configuration#permissões) e [Permissões dos runbooks](/docs/runbooks/configuration#permissões).

As regras de uma área (regras de rótulos, de proprietários, de plantão, de agrupamento e de lembretes), os campos personalizados, os SLAs e os segredos são configuração do projeto: exigem `ProjectAdmin`, qualquer que seja a função de área da pessoa. O mesmo vale para chaves de API, equipes e suas permissões, rótulos, SSO e domínios — as funções Settings cuidam dos serviços, sondas, infraestrutura e integrações do projeto, não de quem pode fazer o quê.

O faturamento tem três funções próprias. `BillingViewer` lê o faturamento do projeto — o plano e a assinatura, as faturas, o uso, os saldos, os créditos de IA, as formas de pagamento e os dados de contato de cobrança — e não altera nada. `BillingMember` também baixa faturas e altera os dados de contato de cobrança. `BillingAdmin` faz o que o `BillingMember` faz e liga e desliga SMS, chamadas telefônicas, WhatsApp e Telegram. Alterar o plano, as formas de pagamento ou os saldos, e pagar faturas, exige `ProjectOwner` ou **Manage Billing**; nas páginas de faturamento esses botões ficam bloqueados para todos os outros e dizem quem pode usá-los.

Todas as {{PERMISSION_ROLE_COUNT}} funções estão listadas na [Referência de permissões](/docs/permissions/reference).

### Níveis de produto

Um nível de produto dá a uma equipe um único produto, em um único nível, e nada mais do projeto: `CloudAdmin`, `NetworkViewer`, `HostMember`. Cada nível faz nos registros próprios do produto o que uma função de todo o projeto faz em todos os registros:

- **Visualizador** lê ali o que a função Visualizador lê, e não altera nada.
- **Membro** também cria, altera e exclui os registros do produto, como faz um Membro do projeto.
- **Administrador** também faz ali o que um Administrador do projeto faz: as configurações do produto, as suas conexões e credenciais, e as suas regras de rótulos e de proprietários.

Um nível nunca alcança outro produto, nem as configurações, as equipes, os membros, as chaves de API, o SSO ou o faturamento do projeto.

:::steps
1. Abra a página **Permissões** da equipe.
2. Em **Acesso aos produtos**, escolha um nível para cada produto com que a equipe trabalha. Limpe o nível de um produto para tirar esse produto da equipe.
:::

- **Monitores, Incidentes e as outras áreas com funções próprias** são dados com **Adicionar função**, em **Uma área**. O mesmo vale para as funções de Telemetry, para Registros, Métricas, Traços, Perfis e Exceções, e para as funções Security.
- **IA / LLM, Inventário e Formulários** têm só um nível Visualizador e um nível Administrador, porque um Membro do projeto não altera nada neles.
- **Um nível é uma permissão como qualquer outra.** Você pode limitá-lo a alguns rótulos ou aos registros próprios na tabela de permissões, bloqueá-lo, colocá-lo em uma função personalizada ou dá-lo a uma chave de API. Como com toda permissão, você só pode dar um nível se você mesmo o tiver, a menos que seja Proprietário do projeto. Se um bloqueio tira de você parte de um nível, você também não pode dar esse nível; um Proprietário do projeto ainda pode, mas não a uma chave de API. Um workflow age como Administrador do projeto, a menos que o [Executar como](/docs/workflows/configuration#executar-como) dele diga outra coisa, então o mesmo vale para tudo o que permite construir workflows em todo o projeto, como Membro do projeto ou `WorkflowAdmin`, se um bloqueio tira de você parte de Administrador do projeto.
- **Um nível lê os registros do produto, não a sua telemetria.** Uma equipe com `HostViewer` vê os hosts do projeto, e precisa também de `TelemetryViewer` para os gráficos deles.
- **Os status dos monitores e as sondas são de todo o projeto.** Cada membro lê como um status se chama, assim como lê os rótulos. Quem pode configurar algo para o qual uma sonda trabalha, como um dispositivo de rede, um vCenter ou um banco de dados, escolhe para isso uma das sondas do projeto.

### Permissões granulares

Cada capacidade individual também pode ser atribuída sozinha — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` e mais {{PERMISSION_TOTAL_COUNT}}. Use-as quando uma função for ampla demais e você precisar conceder exatamente uma coisa.

Uma permissão para alterar ou excluir algo só alcança o que você também pode ler, então conceda com ela a permissão de leitura correspondente: `EditProjectIncident` não altera nenhum incidente sem `ReadProjectIncident`. Um registro lido por meio de outro, como a nota de um incidente, também precisa de uma permissão para ler esse outro registro: `ReadIncidentInternalNote` não alcança nenhuma nota sem uma permissão para ler incidentes, e `CreateIncidentInternalNote` só adiciona uma nota a um incidente que você pode ler. As funções já incluem as duas.

Essas também são as chaves que você usa ao criar chaves de API, e as que a API e o provedor Terraform esperam.

A lista completa está na [Referência de permissões](/docs/permissions/reference).

### Funções personalizadas

Uma função personalizada é um conjunto de permissões que você nomeia uma vez e dá a equipes e chaves de API: por exemplo, um «Responsável por incidentes» feito de `IncidentMember`, `AlertMember` e `OnCallViewer`, ou um «Líder de equipe». Cada equipe e cada chave a que você a dá recebe as mesmas permissões, e você as altera para todas em um só lugar. No OneUptime Cloud, as funções personalizadas exigem o plano Scale, como alterar as permissões de uma equipe. Na hospedagem própria, elas fazem parte da Enterprise Edition: na Community Edition, as funções que suas equipes e chaves de API já têm continuam valendo e podem ser tiradas de uma equipe ou chave ou excluídas, mas não criadas nem alteradas.

:::steps
1. Abra **Equipes** no menu **Produtos**, em **Configurações**. Expanda **Configurações** no menu lateral, escolha **Funções** e clique em **Criar: Função personalizada**.
2. Digite o **Nome** dela e escolha em **Permissões** as funções integradas que ela reúne, para cada recurso do projeto. A descrição fica em **Mais campos**.
3. Crie a função. Ela abre na sua página, onde **Adicionar função** adiciona outra função integrada e **Adicionar permissão** (no menu **⋯** do cartão) uma permissão avulsa, cada uma com um escopo e rótulos, como em uma equipe.
4. Clique em **Dar a uma equipe** em **Equipes com esta função**, ou em **Dar a uma chave de API** em **Chaves de API com esta função**. A página **Permissões** de uma equipe e a página de uma chave de API também têm **Adicionar função personalizada**, em **Mais configurações**, e **Criar equipe** e **Criar: Chave de API** oferecem em **Acesso** as funções personalizadas que você poderia dar.
:::

- Os membros de uma equipe recebem cada permissão das funções personalizadas dela, com o mesmo escopo e os mesmos rótulos, exatamente como se a equipe as tivesse. Um bloqueio na equipe continua vencendo.
- Uma função continua ligada às equipes e chaves de API que a têm: uma alteração nela chega a todas na hora, e a página da função diz quantas equipes, pessoas e chaves são. Ela também chega aos workflows executados com a função, que a página da função lista em **Fluxos de trabalho executados como esta função**. **Remover** tira a função de uma equipe ou chave. Excluir a própria função tira as permissões dela de cada equipe e chave que a tem; elas mantêm tudo o mais que têm. Workflows executados com a função parariam, então a exclusão dela os lista e pergunta com o que eles são executados daqui em diante: as permissões padrão ou outra função que você poderia dar a uma equipe. Quem não pode editar workflows não pode excluí-la até que eles sejam alterados.
- Você só pode pôr em uma função, e dar como função a uma equipe ou a uma chave de API, o que poderia dar a ela diretamente: uma função com uma permissão que você não tem com o mesmo escopo ou um mais amplo, ou da qual um bloqueio tira de você uma parte, é recusada, e a recusa nomeia a permissão e o bloqueio. Uma função nunca contém `ProjectOwner`, e **Owners** e **Admin** nunca recebem uma.
- A página **Permissões** de uma equipe e a página de uma chave de API listam suas funções personalizadas em **Mais configurações**, depois das permissões próprias; o cabeçalho recolhido diz quantas elas têm. O que uma função dá é alterado na página da função, não na da equipe nem na da chave.
- Uma chave de API recebe cada permissão das funções personalizadas dela, com os mesmos rótulos, como se a chave as tivesse, e um bloqueio na chave continua vencendo. Uma permissão que a função limita ao que alguém possui não dá nada a uma chave: uma chave não possui nada.
- As funções integradas aparecem em **Funções integradas**, no fim da página **Funções**.

### Permitir e bloquear

Cada equipe tem duas listas:

- **Permissões** (permitir) — o que esta equipe pode fazer.
- **Bloquear permissões** — o que esta equipe nunca pode fazer, independentemente de qualquer entrada permitida.

As duas ficam na página **Permissões** da equipe. Poucas equipes precisam de um bloqueio, por isso as permissões bloqueadas ficam recolhidas em **Mais configurações**, no fim da página.

> [!WARNING]
> **O bloqueio sempre vence.** Uma entrada de bloqueio sem rótulos remove essa capacidade da equipe por completo. Uma entrada de bloqueio com rótulos a remove apenas para os recursos que carregam esses rótulos — útil para «esta equipe pode editar monitores, exceto os rotulados como Production». Uma execução de runbook não tem rótulos, então para iniciar execuções e fazê-las avançar contam os rótulos do runbook.

Uma permissão não pode ter rótulos de restrição nas duas listas ao mesmo tempo; o OneUptime recusa a segunda com uma explicação.

As entradas permitidas de um usuário se somam entre todas as suas equipes, mas um bloqueio se aplica a tudo o que o usuário faz: um bloqueio sem rótulos em uma equipe retira a capacidade mesmo onde outra equipe a permite, e uma entrada de bloqueio nunca concede nada. Se alguém tem menos acesso do que você espera, procure um bloqueio em cada uma das equipes dele; se tem mais, procure uma permissão concedida em cada equipe.

### Alterar um estado

Um incidente, um alerta, um episódio de alertas ou de incidentes e um evento de manutenção mudam de estado, e um monitor muda de status, por uma nova linha na sua linha do tempo de estados. **Confirmar**, **Resolver**, **Alterar estado**, a página **Linha do tempo de estado**, a API e os fluxos de trabalho adicionam todos uma. Adicioná-la exige a permissão de criação dessa linha do tempo, junto com uma permissão para ler o registro que ela altera:

| Para alterar o estado de | É preciso |
| --- | --- |
| Um incidente | **Create Incident State Timeline** |
| Um alerta | **Create Alert State Timeline** |
| Um episódio de alertas | **Create Alert Episode State Timeline** |
| Um episódio de incidentes | **Create Incident Episode State Timeline** |
| Um evento de manutenção | **Create Scheduled Maintenance State Timeline** |
| Um monitor (seu status) | **Create Monitor Status Timeline** |

O registro então recebe o novo estado do próprio OneUptime, com o que o acompanha, como quando um episódio foi resolvido ou quando um evento de manutenção volta a lembrar seus assinantes. Então uma mudança não exige também uma permissão para editar o registro: uma função personalizada com **Create Incident State Timeline** mas sem **Edit Incident** altera o estado de um incidente. Para impedir que uma equipe altere estados, bloqueie a permissão de criação da linha do tempo; um bloqueio em **Edit Incident** não afeta as mudanças de estado. Rótulos, proprietários e registros privados restringem a permissão de criação da linha do tempo como restringem qualquer outra, por meio do registro cujo estado ela altera: veja as regras de escopo mais abaixo.

Só o estado é escrito por você. Uma nota publicada com uma mudança é publicada em seu nome e exige a permissão própria da nota, como descrito em [Avisar os assinantes da página de status sobre uma mudança de estado](/docs/incidents/states-and-severities#avisar-os-assinantes-da-página-de-status-sobre-uma-mudança-de-estado). Confirmar os alertas de um incidente enquanto você o declara exige o mesmo que confirmar cada um deles na própria página: **Create Alert State Timeline**, restringida por meio de cada alerta, e nenhum **Edit Alert**. Veja [Confirmar os alertas ao declarar](/docs/incidents/linked-alerts#confirmar-os-alertas-ao-declarar).

## Escopo: até onde vai uma permissão concedida

Toda permissão concedida tem um escopo: quando você a adiciona, **Escopo** fica em **Mais campos** e começa na primeira destas opções:

| Escopo | Significado |
| --- | --- |
| Todos os recursos no projeto | O padrão, e o que a maioria das equipes precisa. A permissão se aplica a todos os recursos correspondentes. |
| Apenas os recursos que pertencem a eles | A permissão só se aplica a recursos que pertencem à pessoa que age ou à equipe a que ela é dada, não a recursos que pertencem só a outra equipe dessa pessoa. |
| Apenas os recursos com certos rótulos | A permissão só se aplica a recursos que carregam pelo menos um dos rótulos escolhidos. |

Uma função recebe as três respostas. Uma permissão individual, adicionada com **Adicionar permissão**, recebe um escopo onde quer que um escopo a restrinja, apenas com as respostas que a restringem: **Create Workflow** pode ser limitada aos fluxos de trabalho que uma equipe possui, ou a alguns rótulos, assim como **Edit Workflow**, enquanto uma permissão sobre algo que todos compartilham, como **Create Label**, não oferece escopo, porque nenhum a restringiria. A permissão individual de uma chave de API aceita rótulos onde quer que os rótulos a restrinjam. Um bloqueio nunca se limita a recursos próprios: ele retira uma permissão em todo lugar ou, com rótulos, dos recursos que os carregam.

**Próprios** é a forma mais simples de montar um modelo de «cada um cuida dos seus próprios serviços»: dê a uma equipe `MonitorAdmin` com escopo Próprios e depois torne essa equipe proprietária dos monitores pelos quais ela é responsável. Isso restringe todo recurso que pode ter proprietários — monitores, incidentes, painéis, serviços, grupos de monitores, escalas de plantão e afins — e o que pertence a eles, como as camadas de uma escala. Sondas, Runners, agentes de IA, escalas de plantão, sites de rede e modelos de incidentes e de manutenção são aquilo com que outros recursos são configurados, então uma permissão com escopo Próprios continua lendo todos eles, e você pode escolher qualquer um; ela só altera e exclui aqueles dos quais você ou suas equipes são proprietários. A chave de um Runner, que permite a quem a tem agir como esse Runner, só aparece nos Runners dos quais você ou suas equipes são proprietários. A configuração do projeto (estados de incidentes, rótulos) não tem proprietário, então uma função com escopo Próprios se comporta normalmente ali. As páginas próprias do Data Observability também respeitam o seu escopo: a **Visão geral**, **Problemas** e o número ao lado de **Visão geral** contam e listam só as tabelas, verificações e pipelines que você pode ler, e uma ação sobre uma tabela ou verificação, como **Executar agora**, alcança só uma que você pode ler ou alterar.

A permissão com escopo Próprios de cada equipe alcança o que pertence a essa equipe, não o que pertence às outras equipes da pessoa. Quem está em duas equipes, uma com `IncidentMember` com escopo Próprios e outra com `Viewer` com escopo Próprios, altera os incidentes que pertencem à primeira equipe e os seus próprios, e só vê os incidentes que pertencem à segunda. Uma permissão com escopo Próprios também só adiciona proprietários a recursos que pertencem à pessoa ou à equipe a que ela é dada, então a primeira equipe não pode virar proprietária dos incidentes da segunda para contornar isso. A permissão com escopo Próprios de uma função personalizada alcança o que pertence a cada equipe que recebeu a função.

**Rótulos** é a versão mais manual da mesma ideia: marque os recursos e depois conceda permissões restritas a essas marcas.

Um detalhe que só quem pode alterar um recurso lê, como as chaves secretas de um monitor, a chave de um Runner, a URL de webhook de um fluxo de trabalho ou as credenciais SNMP de um dispositivo de rede, também segue os rótulos. Com `Viewer` em todo o projeto e `ProjectMember` limitado ao rótulo Production, você abre todos os monitores e vê as chaves secretas apenas dos monitores com o rótulo Production. Um filtro por esse detalhe alcança apenas os recursos em que você pode vê-lo, e ordenar por ele é recusado: uma lista não oferece ordenar por ele, e o (i) ao lado do nome dele explica por quê. Em um formulário de edição, um detalhe assim que você não pode ver neste recurso começa em branco, e deixá-lo em branco mantém o que está salvo. O mesmo vale quando o OneUptime lista recursos de todos os seus projetos, cada projeto conforme as suas permissões nele, e quando um detalhe é lido por meio de outro recurso, como o relatório que uma sonda mantém do seu receptor de traps SNMP e que a **Visão geral** de um dispositivo de rede mostra: você só o vê onde a sua permissão para lê-lo alcança.

**Um detalhe de um recurso mostrado em outro segue as permissões do primeiro.** A sensibilidade, a exposição e a pontuação de risco de um repositório de dados, que suas tabelas, problemas, descobertas, acessos e varreduras mostram, só são lidas onde você pode lê-las no próprio repositório: com uma permissão restrita a alguns rótulos, nos repositórios que têm um deles; com escopo Próprios, nos repositórios dos quais você ou suas equipes são proprietários; e nunca em um repositório com um rótulo que um bloqueio retira. O mesmo vale para todo detalhe desse tipo, como as contagens de uma varredura nas descobertas que ela verificou, o ID de uma conta de nuvem nos repositórios de dados dela e o status de uma execução de playbook nos bloqueios que ela fez, que você só lê quando pode ler o caso de segurança para o qual ela foi executada. Em outros lugares, o detalhe fica vazio, e nunca é mostrado como algo que não é. Filtrar uma lista por um detalhe assim, como as tabelas pela pontuação de risco do repositório delas, encontra apenas os recursos onde você pode lê-lo, e ordenar por ele é recusado enquanto a lista tiver um onde você não pode.

**O Dashboard bloqueia o que a sua permissão não alcança, e diz por quê.** Em um recurso fora do alcance dela, **Editar** e **Excluir** ficam bloqueados, dizendo a quais rótulos a sua permissão está limitada, que ela está limitada aos recursos dos quais você ou suas equipes são proprietários, ou as duas coisas. O mesmo vale para o que pertence ao recurso, como seus proprietários: em um monitor fora dos seus rótulos, ou em um do qual nem você nem suas equipes são proprietários quando a sua permissão tem escopo Próprios, **Adicionar proprietário** fica bloqueado e os proprietários não podem ser removidos. O que pertence a um monitor mas também nomeia outro recurso com rótulos próprios, como as sondas que o verificam, ou os monitores de uma página de status, é bloqueado pelos rótulos de ambos: uma permissão restrita a rótulos o alcança por qualquer um dos dois, e um bloqueio com rótulos o retira por qualquer um dos dois. Assim, **Excluir** em uma sonda fica bloqueado quando nem o monitor nem a sonda têm um rótulo ao qual sua permissão está restrita, dizendo isso, e quando qualquer um dos dois tem um rótulo que um bloqueio retira, dizendo qual. Adicionar uma é decidido quando você salva, porque a sonda é escolhida no formulário, e o mesmo vale para uma linha que nomeia um recurso que você não pode ler. Para saber se você é proprietário de um recurso, a página dele pergunta uma vez ao OneUptime quem é o proprietário, e oferece os botões que dependem da resposta assim que ela chega; uma lista pergunta uma vez pelas linhas na tela. As listas bloqueiam cada linha da mesma forma, e excluir várias linhas de uma vez deixa de fora as que você não pode excluir, dizendo por quê.

**Agir sobre o projeto inteiro exige uma permissão que o alcance.** **Executar agora** de uma regra aplica a regra a todos os recursos do projeto, e as regras de atribuição de site, de rótulo de dispositivo e de importação automática de uma rede a todos os dispositivos de rede ou varreduras, então isso exige permissões com escopo em todos os recursos do projeto: uma permissão restrita a rótulos ou a recursos próprios não basta, e um bloqueio com rótulos nos recursos que uma execução altera recusa a execução, porque ela também alteraria os recursos que carregam esses rótulos. Uma substituição de usuário global se aplica a todas as políticas de plantão, então adicioná-la ou excluí-la exige da mesma forma a permissão de substituições com escopo em todos os recursos do projeto; uma equipe com escopo no que ela possui, ou em alguns rótulos, adiciona substituições nessas escalas e políticas. Veja [Quem pode adicionar substituições](/docs/on-call/user-overrides#quem-pode-adicionar-substituições). Um calendário de feriados é compartilhado por todo o projeto, então criar, editar ou excluir um, ou um feriado dele, também exige a permissão de escalas de plantão com escopo em todos os recursos do projeto; uma equipe com escopo menor ainda escolhe um calendário para as camadas das próprias escalas. Veja [Feriados](/docs/on-call/schedules#feriados).

Algumas funções valem para o projeto inteiro por definição e não oferecem escopo algum, porque restringi-las não faria sentido — «Administrador de cobrança, mas só para o faturamento que é meu» não descreve nada:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Proprietários

Um proprietário é um usuário ou uma equipe ligado a um recurso específico. A maioria dos recursos que representam algo que você opera — monitores, incidentes, alertas, eventos de manutenção, políticas de plantão, painéis, serviços, páginas de status, fluxos de trabalho, runbooks e SLOs — tem uma aba **Proprietários**.

Os proprietários fazem dois trabalhos:

1. **Notificação.** Os proprietários são quem o OneUptime avisa quando algo acontece com o recurso — um monitor cai, um incidente é criado, um SLO começa a consumir seu orçamento de erros.
2. **Acesso, quando você pede.** A propriedade é aquilo contra o que o escopo de permissão `Owned` (Próprios) é resolvido. Um usuário corresponde se ele mesmo é proprietário, ou se qualquer equipe a que ele pertence é proprietária.

A propriedade sozinha não concede nada. Ser proprietário de um monitor não permite editá-lo, a menos que uma equipe a que você pertence também tenha uma permissão sobre monitores. A propriedade restringe o acesso; ela nunca o amplia.

Quem é proprietário de um recurso é lido por meio do recurso. Os proprietários de um monitor ou de qualquer outro recurso só são listados, lidos, adicionados e removidos por quem pode ler esse recurso, e uma permissão apenas sobre os proprietários não alcança os proprietários de nenhum recurso que você não pode ler. Adicionar e remover proprietários também segue o escopo da permissão que o permite: com o escopo `Owned`, ela só alcança os recursos dos quais você ou uma das suas equipes já são proprietários, por mais recursos que você possa ler, então poder ler um monitor não permite que você se torne o proprietário dele. Um proprietário é adicionado ou removido, mas nunca movido para outro recurso.

### Proprietários de equipes

Uma equipe também tem proprietários: as pessoas e equipes que cuidam dela. Eles aparecem na página da equipe e na lista de equipes, e são adicionados e removidos com **Edit Team**. As equipes **Owners** e **Admin**, que vêm com todo projeto, não têm nenhum. Para adicionar ou remover proprietários de várias equipes de uma vez, selecione-as na lista de equipes e escolha **Adicionar proprietário** ou **Remover proprietário** em **Ações em massa**; as equipes **Owners** e **Admin** são ignoradas.

Seis permissões de equipe podem ser limitadas ao escopo Próprios: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** e **Edit Team Permissions**. Com escopo Próprios, cada uma alcança apenas as equipes que pertencem a você ou à equipe a que ela é dada, com seus membros, permissões, funções personalizadas e configurações de conformidade. Quem cria uma equipe com **Create Team** com escopo Próprios se torna o primeiro proprietário dela. A leitura de equipes nunca é restringida: uma equipe é escolhida em todo lugar como proprietária, como responsável de plantão e como destinatária, então todos que podem ler equipes veem todas as equipes, quem está nelas e o que elas podem fazer.

Há duas formas de deixar as pessoas cuidarem das próprias equipes. Torne uma equipe proprietária de si mesma e dê a ela **Invite New Members** e **Remove Team Members** com escopo Próprios: os membros dela então convidam pessoas para a equipe e as removem. Ou adicione pessoas como proprietárias das suas equipes e dê à equipe **Members** as mesmas duas permissões com escopo Próprios: cada pessoa então cuida das equipes que lhe pertencem. Convidar alguém entrega a essa pessoa as permissões da equipe, e você só pode entregar permissões que tem: um membro de uma equipe tem as permissões dela por meio dela, então pode convidar pessoas para ela, a menos que um bloqueio lhe tire parte dessas permissões.

**Edit Team Permissions** com escopo Próprios dá permissões e funções personalizadas apenas às equipes que alcança, e só ali as retira; como em todo lugar, você só pode dar o que tem e nenhum bloqueio tira de você. Ela nunca altera uma função personalizada em si: uma função personalizada pode ser dada a qualquer equipe, então alterá-la exige **Edit Team Permissions** para o projeto inteiro.

## Rótulos

Rótulos são marcas válidas em todo o projeto que você coloca nos recursos. Eles servem a dois propósitos: filtrar e agrupar no painel, e restringir permissões como descrito acima.

Uma restrição por rótulos é satisfeita se o recurso carrega **pelo menos um** dos rótulos da permissão. Um recurso sem nenhum rótulo não satisfaz nenhuma permissão restrita por rótulos.

Um registro sem rótulos próprios, como a nota de um incidente, um anúncio de uma página de status ou um insight de IA sobre um serviço ou um host, carrega os rótulos dos registros aos quais pertence ou de que trata. Uma permissão restrita a rótulos o alcança quando um desses registros carrega um dos rótulos da permissão, e um bloqueio com rótulos o retira quando um deles carrega um rótulo bloqueado, para leitura, alteração e exclusão igualmente. Um registro que não trata de nenhum deles, como um insight de IA sobre o projeto como um todo, pertence ao projeto: uma restrição por rótulos não o restringe, e um bloqueio com rótulos não o retira. Os rótulos de uma página de status excluída permanecem nos anúncios dela: um bloqueio com um desses rótulos ainda os retira, mesmo depois de serem colocados em outras páginas. Um insight de IA que não diz de que trata só é lido por quem pode ler todos os insights.

Onde encontrar: **Configurações do projeto > Básico > Rótulos**. A cor de um novo rótulo já vem escolhida quando o formulário dele abre, uma que os rótulos listados na página ainda não usam; escolha outra se quiser. No OneUptime Cloud, criar e alterar rótulos exige o plano Growth.

## Telemetria

Logs, traces, métricas, exceções, perfis e reproduções de sessão pertencem ao recurso que os enviou: um serviço, um host, um cluster Kubernetes, um monitor, uma aplicação RUM e afins. Uma permissão de telemetria lê até onde o seu escopo alcança:

- **Todos os recursos** lê a telemetria de todos os recursos do projeto.
- **Próprios** lê a telemetria dos recursos que você ou uma das suas equipes possuem, e a telemetria que não nomeia nenhum recurso.
- **Rótulos** lê a telemetria dos recursos que carregam um dos rótulos da permissão.

Um bloqueio com rótulos em uma permissão de telemetria deixa de fora a telemetria dos recursos que carregam esses rótulos, seja o que for que você tenha além disso. Isso vale onde quer que a telemetria seja lida: nos exploradores e seus gráficos, filtros e listas de atributos, nas exportações, nas reproduções de sessão e no que o assistente de IA lê por você. Isso também vale depois que um recurso é excluído, enquanto a telemetria dele for mantida. Próprios e Rótulos não leem mais a telemetria de um recurso excluído. A lista de nomes de métricas mostra as métricas que um serviço que você pode ler reporta, e as métricas que nenhum serviço reporta, como as de hosts e clusters. Se você também pode ler a telemetria de outros tipos de recursos, como hosts ou clusters, ela mostra todos os nomes de métricas.

Excluir telemetria se mantém nos mesmos recursos: uma exclusão alcança as linhas dos recursos que tanto a sua permissão para ler o sinal quanto a sua permissão para excluí-lo alcançam, menos as que um bloqueio com rótulos em qualquer uma delas retira, e é feita em um projeto de cada vez.

Os logs de monitor, o histórico de SLO, os fluxos de rede e as alocações de custo do Kubernetes são lidos da mesma forma, por meio do monitor, do SLO, do dispositivo de rede ou do cluster a que pertencem: Próprios e Rótulos alcançam as linhas dos registros que você pode ler, e um bloqueio com rótulos deixa de fora as linhas dos registros que carregam esses rótulos. O log de auditoria e os indicadores de inteligência de ameaças são lidos em todo o projeto por quem pode lê-los.

## Chaves de API

As chaves de API recebem permissões diretamente, na própria chave, ou pelas funções personalizadas que recebem — elas não pertencem a equipes e não são afetadas pela participação em equipes.

- Atribua as mesmas permissões granulares, funções e funções personalizadas que você daria a uma equipe.
- As chaves suportam **permissões bloqueadas** e **restrições por rótulos**, da mesma forma que as equipes.
- As chaves **não** suportam o escopo Próprios. A propriedade é resolvida contra um usuário, e uma chave não é um usuário, então conceda às chaves o acesso de que precisam de forma explícita. A permissão de uma função personalizada com o escopo Próprios não dá nada a uma chave.

**Criar uma chave** pede um nome e o **Acesso** dela:

| Acesso | O que a chave pode fazer |
| --- | --- |
| Administrador do projeto | Criar, alterar e excluir qualquer coisa no projeto, incluindo as configurações dele. Não o faturamento, nem excluir o projeto. |
| Membro do projeto | Criar, alterar e excluir monitores, incidentes, páginas de status e os outros recursos do projeto, como um membro do projeto pode. |
| Visualizador | Ler tudo no projeto e não alterar nada. |
| Uma função personalizada | Tudo o que a função permite, exceto o que ela limita a recursos que alguém possui. Aparece quando seu projeto tem uma que você poderia dar. |
| Escolher as permissões depois | Nada ainda. Escolhido de início. |

:::steps
1. Abra **Configurações do projeto > Avançado > Chaves de API** e clique em **Criar: Chave de API**. No OneUptime Cloud, as chaves de API exigem o plano Growth.
2. Digite o **Nome** da chave e escolha o **Acesso** dela. A descrição e a data de expiração ficam em **Mais campos**; uma chave expira um ano depois do dia em que é criada, a menos que você escolha outra data, e a seção recolhida diz isso.
3. Crie a chave. O OneUptime a mostra uma única vez, em uma caixa de diálogo: copie-a ali. Depois, a página dela se abre.
:::

A função que você escolher se torna a primeira permissão da chave assim que a chave existe, exatamente como se você a tivesse adicionado na página da chave. Só são oferecidas as funções que você mesmo tem — uma chave nunca pode receber mais do que a pessoa que a dá tem — e quem pode criar chaves mas não alterar o que elas podem fazer não é consultado.

Na página de uma chave, **Funções personalizadas**, em **Mais configurações**, lista as funções personalizadas da chave assim que seu projeto tem uma, e **Adicionar função personalizada** dá outra a ela. **Adicionar função** adiciona uma função da mesma lista que a aba Permissões de uma equipe oferece, e **Adicionar permissão** (no menu **⋯** do cartão) adiciona uma permissão granular. **Bloquear permissões** fica em **Mais configurações**, no fim da página, cujo cabeçalho recolhido mostra quantas a chave tem.

> [!TIP]
> Dê a cada integração a sua própria chave, com o conjunto de permissões mais restrito que funcione, para poder revogar uma sem atrapalhar as outras.

## Como o OneUptime decide se uma requisição é permitida

Para um usuário conectado, em ordem:

```mermaid title="Como uma requisição é decidida"
flowchart TB
    Request["Uma requisição"]
    Teams["As suas equipes neste projeto<br/>(só convites aceitos)"]
    Block{"Um bloqueio sem rótulos<br/>nesta operação?"}
    Allow{"Uma permissão<br/>que a permita?"}
    Scope["Restringir ao escopo dela:<br/>Todos, Próprios ou Rótulos"]
    LabelBlocks["Deixar de fora os registros<br/>que um bloqueio com rótulos retira"]
    Read["Limitar alterações e exclusões<br/>ao que você pode ler"]
    Refused["Recusada"]
    Allowed["Permitida, nos<br/>registros restantes"]
    Request --> Teams --> Block
    Block -->|"sim"| Refused
    Block -->|"não"| Allow
    Allow -->|"não"| Refused
    Allow -->|"sim"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Encontrar as equipes a que o usuário pertence neste projeto, contando apenas convites aceitos. Uma requisição alcança apenas os registros deste projeto: um registro de outro projeto, indicado pelo seu id ou em um filtro, é tratado como se não existisse.
2. Reunir todas as linhas de permissão dessas equipes — permitidas e bloqueadas — cada uma com seus rótulos e seu escopo.
3. Verificar primeiro a lista de bloqueios. Um bloqueio sem rótulos em qualquer permissão que a tabela de destino aceite para essa operação rejeita a requisição de imediato, seja qual for a equipe em que estiver.
4. Verificar a lista de permitidas. A requisição precisa de pelo menos uma permissão que a tabela de destino aceite para essa operação. Em um recurso operacional — um monitor, um incidente, um painel e afins — a permissão **All Operational Resources** correspondente (Create, Read, Edit ou Delete) também conta, a menos que ela própria esteja bloqueada.
5. Aplicar o escopo. Concessões com escopo Próprios restringem a consulta aos recursos próprios; as de rótulos restringem aos rótulos correspondentes. Se qualquer outra concessão para a mesma operação for mais ampla, a mais ampla vence. Uma concessão com escopo Próprios e uma por rótulos para a mesma operação, em duas equipes por exemplo, alcançam seus recursos juntas: os recursos que carregam um dos rótulos e os recursos que você ou a equipe da concessão Próprios possuem. Um registro sem rótulos próprios, como uma nota de um incidente, satisfaz uma concessão por rótulos quando um dos registros aos quais pertence carrega um dos seus rótulos. Os registros lidos através de um registro assim o seguem: as notas de um caso de segurança são alcançadas quando o incidente que o caso nomeia carrega um dos rótulos da concessão. Uma permissão **All Operational Resources** restrita a rótulos restringe da mesma forma: alcança os recursos operacionais que carregam um dos seus rótulos, como faria a própria permissão do recurso restrita a esses rótulos. Uma criação é restringida da mesma forma: uma permissão para criar páginas de status restrita a rótulos cria apenas páginas de status que carregam um dos seus rótulos, e uma permissão para criar notas de incidentes restrita a rótulos adiciona notas apenas a incidentes que carregam um deles, a menos que outra permissão para a criação alcance o projeto inteiro; uma criação fora deles é recusada com uma mensagem que indica os rótulos permitidos. Uma permissão para criar com o escopo Próprios cria um recurso com proprietários próprios, como um monitor ou uma página de status, apenas para uma pessoa, que passa a ser sua proprietária, e uma nota apenas em um incidente de que você ou uma das suas equipes são proprietários. Uma alteração dos rótulos que um registro carrega é restringida da mesma forma: com uma permissão para alterá-lo restrita a rótulos, o registro mantém pelo menos um deles, a menos que outra permissão para alterá-lo alcance todo o projeto, e uma alteração que tira o último é recusada com uma mensagem que nomeia os rótulos permitidos. Quando a sua permissão para criar um tipo de registro só alcança o que é seu, você se torna proprietário do que cria antes que qualquer outra coisa aconteça com ele, e se não puder sê-lo, a criação é recusada sem deixar nada para trás. Um incidente, um alerta ou um episódio privado é restringido ainda mais: só o alcançam as permissões das equipes que são suas proprietárias, além de todas as de uma pessoa indicada como sua proprietária. Veja [Incidentes, alertas e episódios privados](/docs/permissions/index#incidentes-alertas-e-episódios-privados).
6. Aplicar os bloqueios por rótulos. Um bloqueio com rótulos rejeita a requisição se o recurso de destino carregar um deles. Um bloqueio com rótulos sobre uma permissão **All Operational Resources** retira os recursos que carregam esses rótulos do que essa permissão concede. Quando um registro não tem rótulos próprios, como uma nota de um incidente ou um anúncio de uma página de status, um bloqueio com rótulos o deixa de fora de leituras, alterações e exclusões se um registro ao qual ele pertence carregar um desses rótulos. Uma lista de registros de todos os seus projetos de uma vez, como os incidentes da sua página inicial, restringe os registros de cada projeto pelos seus bloqueios e concessões naquele projeto. Um bloqueio com rótulos sobre uma permissão para criar recusa um registro novo que carrega um dos seus rótulos ou, se não tiver rótulos próprios, que pertence a um registro que carrega um deles. Um bloqueio com rótulos sobre uma permissão para alterar impede que você dê a um registro um dos seus rótulos ou, se ele não tiver rótulos próprios, que o aponte para um registro que carrega um deles.
7. Limitar alterações e exclusões ao que você pode ler. Uma alteração ou exclusão é restringida pelas suas permissões de leitura além da permissão para a alteração: um registro que você não pode ler — fora dos seus rótulos ou proprietários, ou com um rótulo que um bloqueio de leitura retira — não é um que você possa alterar ou excluir, e um bloqueio sem rótulos sobre a leitura de um tipo de registro retira também alterá-lo e excluí-lo. Um registro lido por meio de outro, como uma nota de um incidente ou um anúncio de uma página de status, só é alcançado por meio de um registro que você pode ler: sem permissão para ler incidentes, uma permissão sobre notas não alcança nenhuma nota, um bloqueio com rótulos sobre a leitura de incidentes deixa de fora as notas dos incidentes que os carregam, e quando sua permissão para ler incidentes tem o escopo Próprios, uma permissão sobre notas alcança apenas as notas dos incidentes de que você ou uma das suas equipes são proprietários. Um registro assim também só é criado sob um registro que você pode ler: uma nota só em um incidente que você pode ler, e um anúncio só em páginas de status que você pode ler, cada uma delas; indicar um que você não pode ler é recusado como se não existisse. Com uma permissão que tem o escopo Próprios, um anúncio só é colocado em páginas de status de que você ou uma das suas equipes são proprietários, cada uma delas. Com uma permissão assim, um link entre dois dispositivos de rede ou dois sites precisa de pelo menos uma extremidade de que você ou uma das suas equipes são proprietários. Uma alteração segue a mesma regra: um registro movido para baixo de outro, como um anúncio colocado em outra página de status, só vai para baixo de um registro que você pode ler, e aquilo sob o qual ele já está permanece como está. Os registros que uma criação ou uma alteração lista, como os monitores de um incidente ou os serviços de um alerta, seguem a sua permissão para lê-los quando você tem uma, e sempre um bloqueio com rótulos sobre a leitura deles: um registro fora disso é recusado como se não existisse, enquanto um que o registro já lista permanece. O único registro que uma criação ou uma alteração nomeia em um campo próprio, como o monitor de um alerta ou o monitor que uma página de status mostra, segue a mesma regra, assim como os registros que um modelo preenche, como os monitores e as páginas de status que um modelo de incidente adiciona a um incidente declarado a partir dele; as sondas globais e os agentes de IA da OneUptime continuam abertos a todos os projetos. Uma alteração ou exclusão de um registro, indicado pelo seu ID, que não alcança nada é respondida como se o registro não existisse (`404`) quando você não pode lê-lo, e recusada quando você pode lê-lo, mas não alterá-lo. Uma leitura de um registro pelo seu ID responde `404` da mesma forma quando o registro não existe ou você não pode lê-lo.

Cada campo de um registro é lido com a permissão de leitura do próprio registro: uma permissão para outro tipo de registro nunca o abre. Alguns campos são mais restritos de propósito. Os segredos só são lidos por quem pode editar ou administrar o registro a que pertencem, como as chaves de requisições recebidas e de e-mails recebidos de um monitor e a chave do seu agente de servidor, ou as chaves de webhook e de e-mail recebido de um fluxo de trabalho. Assistir à gravação de uma reprodução de sessão exige **Watch Session Replays**, não apenas **List Session Replays**. A telemetria é lida sinal por sinal: **Read Logs** lê os logs, **Read Traces** lê os traces e **Read Metrics** lê as métricas, incluindo os gráficos de métricas.

Os campos seguem a mesma regra. Um bloqueio sem rótulos sobre a permissão de um campo retira esse campo, e em um recurso operacional a permissão **All Operational Resources** correspondente abre cada campo que qualquer pessoa que possa ler ou alterar o registro pode abrir — mas não um campo mais restrito de propósito, como uma chave secreta.

Uma configuração que guarda credenciais só é nomeada por quem pode lê-la. Uma criação ou uma alteração nomeia um servidor SMTP, um provedor de chamadas e SMS, credenciais SNMP, uma conexão de videochamada, uma chave de API ou um servidor MCP externo — como o servidor SMTP com que uma página de status envia e-mails — somente quando você pode ler esse tipo de configuração; uma que você não pode ler é recusada como se não existisse, enquanto um registro mantém a que já nomeia. Buscar números para comprar em um provedor de chamadas e SMS, ou listar os números que ele possui, exige a mesma leitura. Uma etapa de fluxo de trabalho age como um Administrador do projeto, mas nunca recebe emprestada a leitura de uma configuração que guarda credenciais: ela não nomeia nenhuma; uma pessoa que pode lê-las precisa fazer isso.

A mesma regra decide tudo o mais que pergunta se você tem uma permissão: ações que não são uma simples leitura ou escrita — adicionar crédito de SMS, chamadas ou IA, pagar uma fatura ou testar uma regra de notificação — e os botões que o OneUptime mostra a você. Um botão que você não pode usar aparece bloqueado e diz por quê; quando um bloqueio em uma das suas equipes é o motivo, ele nomeia a permissão bloqueada.

As atualizações ao vivo seguem a mesma regra. Quando um registro é criado, alterado ou excluído, o OneUptime avisa as páginas abertas das pessoas que podem ler esse registro, e de mais ninguém. O que limita o que você lê limita também as suas atualizações ao vivo: rótulos, proprietários, um bloqueio com rótulos, um incidente privado ou a conversa de IA de outra pessoa. Quando uma alteração tira um registro de você, como torná-lo privado, as suas páginas abertas também são avisadas, para que deixem de mostrá-lo. Uma mudança nas suas permissões, um bloqueio ou deixar de ser administrador master chega às suas páginas abertas na hora.

As atualizações ao vivo também terminam com o login que as abriu. Sair, alterar a sua senha ou ser bloqueado interrompe na hora as atualizações ao vivo das suas páginas abertas. Uma página aberta renova o login a cada 15 minutos e retoma as suas atualizações ao vivo; quando o login não pode ser renovado, ela leva você à página de login. Um projeto que exige SSO só envia atualizações ao vivo a páginas conectadas com SSO, como faz com todo o resto.

Todo usuário conectado tem ainda um pequeno conjunto de permissões automáticas que cobrem coisas como ler o próprio perfil e as próprias regras de notificação. Essas não são permissões de administração e não liberam os dados de mais ninguém.

As permissões resolvidas ficam em cache por usuário e projeto, e são atualizadas quando a participação em equipes ou as permissões das equipes mudam. Se você alterar permissões e um usuário não vir a mudança na hora, peça para ele recarregar.

### Incidentes, alertas e episódios privados

Um incidente, um alerta ou um episódio marcado como privado só é visto pelos seus proprietários — as pessoas indicadas como seus proprietários e os membros das suas equipes proprietárias que aceitaram o convite — e pelos Proprietários do projeto e Administradores do projeto.

Um registro assim só é alterado com as permissões das equipes que são suas proprietárias e das pessoas indicadas como seus proprietários. Quem está indicado como proprietário age sobre ele com todas as permissões que tem. Qualquer outra pessoa só age sobre ele com as permissões das suas equipes que são proprietárias dele, cada uma com o próprio escopo e os próprios rótulos: a permissão de outra equipe não alcança nenhum registro privado do qual essa equipe não seja proprietária. Isso vale para tudo o que se faz com o registro e com o que pertence a ele — editá-lo, mudar seu estado, suas notas, proprietários, funções, rótulos, alertas vinculados, membros do episódio e chamadas, e excluí-lo — pelo painel, pela API, por ações em massa, pelo Slack, pelo Microsoft Teams ou pelo OneUptime AI. Os Proprietários do projeto e Administradores do projeto alteram qualquer registro privado, e uma chave de API só o faz com `ProjectOwner` ou `ProjectAdmin`.

| Alguém na equipe 1 e na equipe 2 | Um incidente privado da equipe 2 | Um incidente público da equipe 2 |
| --- | --- | --- |
| A equipe 1 tem `ProjectMember`, a equipe 2 tem `Viewer` | Vê e não altera nada | Altera pela equipe 1 |
| A equipe 1 tem `IncidentMember` com escopo Próprios, a equipe 2 tem `Viewer` | Vê e não altera nada | Vê e não altera nada |
| A equipe 2 também tem `IncidentMember` | Altera pela equipe 2 | Altera por qualquer uma das equipes |

Uma equipe proprietária de registros privados, mas sem permissões, usada só para agrupar pessoas, deixa seus membros vê-los e não alterar nenhum. Na página de um registro privado, uma alteração que as equipes proprietárias da pessoa não podem fazer aparece bloqueada e diz por quê. Para que ela possa fazê-la, dê a permissão a uma equipe proprietária, torne proprietária uma equipe que tenha a permissão ou torne a pessoa proprietária.

O que se faz a respeito de um registro privado segue a mesma regra: acionar alguém por causa dele (**Executar política de plantão**, **Acionar agora** e acionamentos pelo Slack, Microsoft Teams, Mattermost ou OneUptime AI), iniciar um runbook para ele ou fazer avançar essa execução, e aprovar, testar em simulação ou descartar uma correção que o OneUptime AI propôs para ele. Cada ação exige sua própria permissão, como acionar políticas de plantão ou iniciar execuções de runbooks, e em um registro privado só a emprestam as equipes que são donas dele, além das pessoas indicadas como seus proprietários. Qualquer outra pessoa é recusada com o motivo, e nada é acionado, executado ou alterado.

O que se faz e se envia a respeito de um registro privado só é lido por quem pode ler o registro: suas execuções de políticas de plantão, suas execuções de runbooks, as correções propostas para ele e os registros dos e-mails, SMS, chamadas, notificações push, mensagens de chat, webhooks e solicitações de IA que o OneUptime enviou sobre ele. As pessoas acionadas por causa dele continuam vendo o seu acionamento.

Excluir um registro privado exclui tudo isso junto com ele, seja qual for a forma como é excluído: um de cada vez ou vários de uma vez, pelo painel, pela API, pelo Terraform ou pelo MCP, pela retenção de registros resolvidos ou junto com o seu projeto. As execuções de runbooks e as correções são excluídas com o incidente ou o alerta ao qual estão vinculadas, privado ou não.

Os comandos que um Runner executou para uma execução de runbook ou uma correção, com o que imprimiram, só são lidos por quem pode ler a execução ou a correção. Eles são excluídos com a execução. Os comandos de uma correção excluída permanecem, como registro do que foi executado na sua infraestrutura, e só os Proprietários do projeto e Administradores do projeto os leem. Os comandos que a OneUptime AI executou para o próprio trabalho seguem esse trabalho. Os de um chat, em Pergunte à IA ou na conversa de IA de um incidente ou alerta, só são lidos pela pessoa que perguntou, não pelos Proprietários do projeto nem pelos Administradores do projeto, e por ninguém depois que o chat é excluído. Os de uma investigação são lidos por quem pode ler o incidente ou alerta que ela investigou e, depois que esse registro é excluído, só pelos Proprietários do projeto e Administradores do projeto. Uma chave de API não lê os comandos de nenhum chat.

O trabalho da OneUptime AI no código também segue um incidente ou alerta privado. As tarefas do Code iniciadas a partir da investigação dele ou de uma das correções dele, as respostas a elas e os pull requests que abriram só são lidos por quem pode ler o registro, nas listas, filtros, buscas e contagens do Code como na própria página de uma tarefa, e, depois que o registro é excluído, só pelos Proprietários do projeto e Administradores do projeto. Abrir um pull request a partir de um registro privado, com **Abrir pull request de correção**, com **Abrir um pull request para o código** sob uma das correções dele ou para uma das ações de acompanhamento do post-mortem dele, exige o mesmo que aprovar as correções dele, por meio das equipes que são donas dele, além das pessoas indicadas como seus proprietários. Qualquer outra pessoa é recusada com o motivo, e na página do registro esses botões ficam bloqueados e dizem por quê. Todos com acesso ao repositório leem o pull request, então um pull request sobre um registro privado diz o que a alteração faz e nada sobre o registro, nem o título nem a análise da investigação. Um Runner anterior a esta mudança não recebe uma correção assim, e a tarefa falha dizendo para atualizar o Runner.

O trabalho que só contém um incidente ou alerta privado também o segue: uma tarefa do Code pedida com o registro como contexto ou à qual uma resposta o adicionou, a tarefa de uma ação de acompanhamento de um post-mortem e um pull request que a OneUptime AI abriu a partir da conversa de IA do registro ou do Pergunte à IA sobre ele. Cada um só é lido por quem pode ler todos os registros que contém e, depois que um deles é excluído, só pelos Proprietários do projeto e Administradores do projeto. O pedido para a ação de acompanhamento de um incidente privado nomeia o incidente só pelo número e pede à OneUptime AI que o deixe fora do pull request.

O que a OneUptime AI guardou, ou aquilo a que uma resposta adicionou depois um registro privado, segue o registro como ele é agora:

- A revisão de produção de um pull request mostra, conta e nomeia só os incidentes que você pode ler agora. Os pontos da OneUptime AI sobre os outros ficam de fora. O comentário já publicado no pull request fica como estava.
- Um pull request que a OneUptime AI abre a partir de um chat também contém os incidentes e alertas que o chat abriu um por um, e os de uma lista cujo título o pull request cita.
- A correção de uma exceção, o pull request de correção de uma investigação, a correção de desempenho de um trace, o pull request para o código de uma correção e a correção em andamento de um insight de IA ou de uma função em Perfis dizem que uma tarefa está oculta quando ela contém um incidente ou alerta privado que você não pode abrir. Não mostram nem o progresso nem o pull request dela.

Um registro que cita um registro privado sem fazer parte dele, como um problema de Data Security, um caso de segurança, um envio de formulário, uma gravação de sessão, ou um alerta ou um incidente públicos em um episódio privado, é lido como antes. Só quem pode ler o registro privado vê ali o seu título e os seus outros campos: para qualquer outra pessoa, um filtro por eles não o encontra, e uma lista que o cita não pode ser ordenada por eles.

Workflows não agem sobre registros privados. As etapas de um workflow agem como Administrador do projeto, mas nunca recebem emprestada a visão dele sobre incidentes, alertas e episódios privados: não encontram nenhum, não alteram nenhum nem acrescentam nada a eles, e um workflow não começa por um deles nem por algo que pertença a ele. Veja [O que os passos de um workflow podem fazer](/docs/workflows/configuration#o-que-os-passos-de-um-workflow-podem-fazer).

### Regras que pertencem a equipes

Uma regra de plantão de incidente ou de alerta, uma regra de plantão de episódio, uma regra de proprietários de incidente e uma regra de notificação do Slack ou do Microsoft Teams podem pertencer a equipes. Uma regra que não pertence a nenhuma equipe é do projeto: todos cujas permissões deixam alterar regras desse tipo podem alterá-la. Uma regra que pertence a equipes só é alterada e excluída com as permissões das equipes a que pertence, e pelos Proprietários do projeto e Administradores do projeto. Todos que podem ler regras continuam a lê-la e veem a quais equipes ela pertence.

Escolha as equipes no formulário da regra, em **Equipes responsáveis** sob **Mais campos**. Escolhê-las exige a permissão sobre as equipes do tipo de regra, como `CreateIncidentOnCallRuleOwningTeam`, que os Proprietários do projeto e Administradores do projeto têm. Adicionar ou remover equipes de uma regra altera a regra; assim, quando uma regra pertence a equipes, só essas equipes e os Proprietários do projeto e Administradores do projeto mudam a quem ela pertence. Em uma lista de regras, uma regra que pertence só a outras equipes é somente leitura para você: suas ações de editar e excluir ficam bloqueadas e nomeiam as equipes a que ela pertence.

A permissão de cada equipe alcança as regras que pertencem a essa equipe. Quem está em duas equipes, uma que pode editar regras de plantão e outra que só pode lê-las, edita toda regra que não pertence a nenhuma equipe e as regras da primeira equipe, e só lê as regras que pertencem apenas à segunda. Uma chave de API só altera uma regra que pertence a equipes com `ProjectOwner` ou `ProjectAdmin`; uma etapa de workflow age como Administrador do projeto. Pela API e pelo Terraform, as equipes responsáveis de uma regra são registros próprios, como `oneuptime_incident_on_call_rule_owning_team`.

## Receitas

**Uma equipe que só observa.** Crie a equipe com **Visualizador** em **Acesso**. Para só algumas áreas, escolha **Escolher as permissões depois** e adicione as funções `*Viewer` por área que ela deve ver.

**Engenheiros de plantão que cuidam dos próprios serviços.** Dê à equipe `MonitorAdmin`, `IncidentMember` e `OnCallMember` com escopo **Próprios**, e depois adicione a equipe como proprietária dos monitores, das políticas de plantão e das escalas que ela opera. O que suas pessoas criam com essas permissões já é delas.

**Prestadores de serviço longe da produção.** Dê à equipe as funções de que ela precisa com escopo **Todos** e depois adicione uma **permissão bloqueada** (em **Mais configurações**, na página Permissões da equipe) para as capacidades sensíveis, restrita ao rótulo `Production`.

**Um pipeline de CI que só informa implantações.** Crie uma chave de API com **Escolher as permissões depois** e depois adicione na página dela só as permissões granulares de que ela precisa — nenhuma função.

**Alguém que não deve alterar o faturamento nem ver faturas.** Dê a essa pessoa `ProjectMember`, não `ProjectAdmin`: um Administrador do projeto não pode alterar o plano, as formas de pagamento nem os saldos, mas lê e baixa as faturas. Para que alguém leia as páginas de faturamento sem alterar nada, dê `BillingViewer`.

Quando o acesso não é o que você espera:

:::details Alguém não consegue ver ou alterar algo que deveria
Verifique se a pessoa aceitou o convite: um membro de equipe pendente não tem permissões. Depois abra cada uma das equipes dela: um bloqueio sem rótulos em qualquer equipe retira a capacidade, e um escopo **Próprios** ou por rótulos só alcança recursos próprios ou rotulados. Um botão bloqueado nomeia a permissão de que precisa, ou o bloqueio que o recusa. Em um incidente, um alerta ou um episódio privado, só contam as permissões das equipes que são suas proprietárias e as das pessoas indicadas como seus proprietários: veja [Incidentes, alertas e episódios privados](/docs/permissions/index#incidentes-alertas-e-episódios-privados).
:::

:::details Alguém pode fazer mais do que você espera
O acesso da pessoa é a união de todas as equipes em que ela está, então procure uma permissão concedida em cada equipe, incluindo **Admin** e **Owners**. Para retirar uma capacidade, seja o que for que as equipes dela permitam, adicione uma permissão bloqueada em uma das equipes dela.
:::

## Próximos passos

:::cards
- [Referência de permissões](/docs/permissions/reference): Cada função e cada permissão granular, geradas a partir do código-fonte do OneUptime.
- [SSO](/docs/identity/sso): Deixe as pessoas entrarem com o seu provedor de identidade.
- [SCIM](/docs/identity/scim): Crie usuários e participações em equipes a partir do seu provedor de identidade.
- [Referência da API](/docs/api-reference/api-reference): Chame a API com uma chave de API e as permissões dela.
:::
