# Alertas e incidentes de taxa de consumo

Os orçamentos de erros dizem onde você está; as regras de taxa de consumo dizem quando é hora de sair da cama. Quando um SLO gasta o orçamento de erros rápido o bastante para importar, uma regra de taxa de consumo gera um alerta, declara um incidente ou as duas coisas, com seu próprio título e descrição, severidade, proprietários, rótulos, escalonamento de plantão e notificações do workspace.

:::cards
- [Como uma regra decide](#como-uma-regra-decide-disparar): Duas janelas, ambas acima do limite.
- [Regras padrão](#regras-padrão): Fast burn, Slow burn e Slow leak, ajustadas à janela do SLO.
- [Criar uma regra](#criar-ou-editar-uma-regra): Cinco etapas na página Burn Rate Rules do SLO.
- [Variáveis de modelo](#o-que-cada-alerta-e-incidente-diz): Escreva seus próprios títulos e descrições.
:::

## O que significa taxa de consumo

A taxa de consumo é a velocidade com que você gasta o orçamento de erros, comparada a um ritmo constante:

```text
burn rate = (share of time that was bad) ÷ (share of time the target allows to be bad)
```

Com uma taxa de consumo de 1, você gasta o orçamento exatamente ao longo da janela e atinge a meta sem nada sobrando. Números maiores esgotam o orçamento antes. Para um SLO de 99,9% em 30 dias:

| Taxa de consumo, se continuar | Orçamento esgotado em |
| --- | --- |
| 1 | 30 dias |
| 2 | 15 dias |
| 6 | 5 dias |
| 14.4 | cerca de 2 dias (50 horas) |

A taxa de consumo não depende de quanto orçamento resta. Ela responde a "quão ruim está agora?", que é o que você precisa saber para decidir se aciona alguém.

Para agir em vez disso conforme o orçamento que resta, por exemplo publicando só trabalho de confiabilidade quando resta um quarto dele, dê ao SLO uma [política de orçamento de erros](/docs/slo/error-budget-policy).

## Como uma regra decide disparar

O OneUptime verifica cada regra de taxa de consumo habilitada a cada avaliação do SLO, a cada 5 minutos. Cada regra mede a taxa de consumo em duas janelas e só dispara quando as duas estão no limite dela ou acima:

- A **janela longa** (por exemplo, 1 hora) mostra que o consumo é sustentado e relevante, e não uma única verificação com falha.
- A **janela curta** (por exemplo, 5 minutos) mostra que ainda está acontecendo. Sem ela, um pico de uma hora atrás continuaria alertando muito depois da recuperação.

Esse é o padrão de várias janelas e várias taxas de consumo do Google SRE Workbook, e o que o OneUptime configura para você.

```mermaid title="O que uma regra de taxa de consumo faz a cada avaliação"
flowchart TB
    start["O SLO é avaliado"] --> long(["Janela longa<br/>no limite<br/>ou acima?"])
    long -->|"Não"| recover["Resolver o que está<br/>aberto, se a resolução<br/>automática estiver ligada"]
    long -->|"Sim"| short(["Janela curta<br/>no limite<br/>ou acima?"])
    short -->|"Não"| hold["Manter aberto<br/>o que está aberto"]
    short -->|"Sim"| fire["Gerar o alerta,<br/>declarar o incidente<br/>ou ambos"]
```

Uma regra não pode disparar até o SLO ter uma janela longa completa de histórico de monitoramento: senão, a primeiríssima verificação com falha de um monitor, dividida por poucos minutos de histórico, daria uma taxa de consumo enorme. Então um SLO novo não pode disparar a regra **Fast burn** na primeira hora, a regra **Slow burn** nas primeiras seis, nem a regra **Slow leak** nos primeiros três dias. Se depois um SLO deixar de ter tanto histórico, por exemplo depois que seus monitores foram trocados por novos, a regra resolve o que abriu em vez de deixar pendurado. Uma regra também não dispara enquanto algum dos monitores do SLO está em uma manutenção programada: veja [Manutenção programada](#manutenção-programada).

Para um SLO com [horário de serviço](/docs/slo/introduction#horário-de-serviço), as duas janelas contêm somente horas de serviço. Com um horário das 09:00 às 17:00, a janela de 6 horas às 10:00 de uma terça-feira volta até as 12:00 de segunda-feira. Fora do horário de serviço as janelas ficam paradas: uma regra não gera nada novo, e o que ela tem aberto continua aberto até o próximo horário de serviço.

## Regras padrão

Todo SLO novo recebe três regras de taxa de consumo. Para uma janela de 30 dias:

| Regra | Limite | Janela longa | Janela curta | Dispara quando |
| --- | --- | --- | --- | --- |
| **Fast burn** | 14.4× | 1 hora | 5 minutos | Cerca de 2% do orçamento é consumido em uma hora: acabaria em cerca de 2 dias. |
| **Slow burn** | 6× | 6 horas | 30 minutos | Cerca de 5% do orçamento é consumido em seis horas: acabaria em cerca de 5 dias. |
| **Slow leak** | 1× | 3 dias | 6 horas | Cerca de 10% do orçamento é consumido em três dias: acabaria até o fim da janela. |

Fast burn e Slow burn são acionamentos: geram um alerta com a severidade de alerta mais alta do projeto. Slow leak é um ticket: gera seu alerta com a severidade de alerta mais baixa do projeto. Ela detecta um consumo constante que as outras duas nunca alcançam: com uma taxa de consumo de 3×, um orçamento de 99,9% acaba em 10 dias, e mesmo assim só Slow leak dispara. Depois que o alerta dela é resolvido, ela espera 24 horas, e não a sua janela longa de 3 dias, antes de gerar outro.

Os limites são calculados para um orçamento de 30 dias, então o OneUptime os ajusta à janela do seu SLO. Fast burn e Slow burn sempre significam "2% do orçamento em 1 hora" e "5% do orçamento em 6 horas":

| Janela do SLO | Limite de Fast burn | Limite de Slow burn |
| --- | --- | --- |
| 7 dias | 3.36× | 1.4× |
| 28 dias | 13.44× | 5.6× |
| 30 dias | 14.4× | 6× |
| 90 dias | 43.2× | 18× |

Slow leak sempre significa "10% do orçamento na sua janela longa". Em uma janela de 30 dias ou mais, as janelas dela continuam em 3 dias e 6 horas, e o limite cresce com a janela. Em uma janela mais curta, a janela longa dela é um décimo da janela do SLO e a curta, um doze avos da longa, então o limite continua em 1×. Se a janela longa continuasse em 3 dias, o limite cairia abaixo de 1× e a regra dispararia em um SLO que está a caminho de cumprir a meta.

| Janela do SLO | Limite de Slow leak | Janela longa | Janela curta |
| --- | --- | --- | --- |
| 7 dias | 1× | 16.8 horas | 84 minutos |
| 28 dias | 1× | 2.8 dias | 5.6 horas |
| 30 dias | 1× | 3 dias | 6 horas |
| 90 dias | 3× | 3 dias | 6 horas |

SLOs de mês do calendário recebem os valores de 30 dias. As regras usam o título e a descrição padrão, resolvem seus alertas automaticamente e não adicionam proprietários nem rótulos. Nenhuma delas declara um incidente, então atualizar o OneUptime nunca começa a declarar incidentes por você. Edite-as, exclua-as ou adicione as suas.

### Adicionar as regras recomendadas a um SLO existente

SLOs criados antes de Slow leak existir têm só Fast burn e Slow burn: atualizar o OneUptime nunca adiciona uma regra que começaria a gerar alertas por conta própria. Enquanto faltar a um SLO uma das três regras padrão, a página **Regras de taxa de consumo** dele as nomeia em um aviso acima da tabela. Clique no botão **Adicionar regras recomendadas** do aviso para ver exatamente o que ele adiciona, ajustado à janela do SLO, e confirme. Ele só adiciona as regras que faltam, e clicar nele de novo não adiciona nada.

Uma regra conta como já existente quando o SLO tem uma regra com o mesmo nome, ou uma com a mesma janela longa, esteja ela ligada ou desligada. Assim, uma regra padrão que você renomeou ou ajustou nunca é adicionada duas vezes. Para que o aviso deixe de oferecer uma regra padrão que você não quer, mantenha a regra e desabilite-a em vez de excluí-la. Você precisa de permissão para criar regras de taxa de consumo de SLO. Cada regra que o botão adiciona é publicada no feed do SLO e registrada nos registros de auditoria dele, como uma regra que você mesmo cria.

### Adicioná-las a vários SLOs de uma vez

Para dar as regras recomendadas a vários SLOs, comece pela lista de SLOs em vez da página de cada SLO.

:::steps
#### Selecionar os SLOs

Abra **SLOs** e selecione os SLOs que quer atualizar. Para incluir todos os SLOs que um filtro mostra, selecione a página inteira e depois todas as correspondências que a lista oferece.

#### Escolher Adicionar regras recomendadas

Abra **Ações em massa** e escolha **Adicionar regras recomendadas**.

#### Conferir o que será adicionado e confirmar

Antes que qualquer coisa seja adicionada, a confirmação conta quantos dos SLOs selecionados recebem cada regra, ajustada à janela de cada um. Quando SLOs com janelas diferentes recebem uma regra em versões diferentes, como Slow leak em um SLO de 7 dias e em um de 30 dias, ela lista cada versão com o limite, as janelas e os SLOs que a recebem. Ela também diz quantos já têm todas as regras recomendadas e quantos não puderam ser lidos. Clique em **Adicionar regras recomendadas** para adicioná-las.
:::

Cada SLO recebe só as regras que lhe faltam, exatamente como a própria página **Regras de taxa de consumo** dele as adicionaria: a mesma verificação do que conta como já existente, e um item no feed e uma entrada nos registros de auditoria para cada regra. O resultado diz, para cada SLO, se regras foram adicionadas, se ele já tinha todas as regras recomendadas ou se ele não foi alterado e por quê, por exemplo um SLO que você não tem permissão para alterar. Um SLO que não é alterado nunca impede os outros, e executar a ação de novo nos mesmos SLOs não adiciona nada. SLOs arquivados não aparecem na lista e as regras nunca são oferecidas a eles, porque eles não são avaliados: desarquive o SLO primeiro.

Scripts podem fazer o mesmo pela API, com uma [chave de API](/docs/api-reference/api-reference) do projeto. As requisições para um único SLO recebem `{ "serviceLevelObjectiveId": "..." }` e respondem com as regras em `rules`. As requisições em massa recebem `{ "serviceLevelObjectiveIds": ["..."] }`, no máximo 100 SLOs por requisição, e respondem com uma entrada para cada SLO em `results`, na ordem pedida:

| Requisição | O que faz |
| --- | --- |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules` | Lista as regras recomendadas que faltam ao SLO. Não grava nada. |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules/add` | Adiciona essas regras e lista o que adicionou. Pedir de novo não adiciona nada. |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules/bulk` | Diz o que falta a cada SLO: `Missing` com as regras, `NothingMissing` ou `Refused` para um SLO que você não tem permissão para ler. Não grava nada. |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add` | Adiciona o que falta a cada SLO, um SLO após o outro: `Added` com as regras, `NothingMissing`, `Refused` ou `Failed` com as regras adicionadas antes da falha. Pedir de novo só adiciona o que ainda falta. |

## Criar ou editar uma regra

Você precisa de permissão para criar regras de taxa de consumo de SLO.

:::steps
### Abrir Burn Rate Rules

Abra o SLO, vá para **Regras de taxa de consumo** na seção **Regras** do menu lateral e clique em **Criar: Regra de taxa de consumo do SLO**, ou edite uma das regras padrão.

### Dar um nome à regra

Em **Regra**, informe um **Nome**, como "Fast burn". Uma regra nova fica ligada; para que ela pare de disparar depois, desligue **Habilitado** no formulário de edição dela.

### Definir a janela de consumo

Em **Janela de consumo**, defina o **Limite da taxa de consumo** (por exemplo `14.4`), a **Janela longa (minutos)** e a **Janela curta (minutos)**, e se quiser a **Supressão de novo disparo (minutos)**. A regra de um SLO de requisições também aceita um **Mínimo de requisições**, por exemplo `100`: a regra ignora uma janela longa que tenha menos requisições do que isso. A regra de um SLO de métrica aceita um **Mínimo de eventos** do mesmo jeito, contado nos eventos da métrica dele.

### Escolher o que ela declara

Em **O que declara**, responda **Quando dispara**: **Criar um alerta**, o padrão, **Declarar um incidente** ou **Ambos**. **Adicionar proprietários do SLO como proprietários** também torna os proprietários do SLO proprietários de tudo o que a regra cria.

### Descrever o alerta e o incidente

As etapas **Alerta** e **Incidente** aparecem só para o que a regra declara. Cada uma tem um título e uma severidade, e seções recolhidas: **Descrição**, **Propriedade e rótulos**, **Plantão** e **Mais campos**, que guarda a resolução automática, a privacidade e as notas de correção. Regras novas começam com o título e a descrição padrão, prontos para editar. Clique em **Criar: Regra de taxa de consumo do SLO** na última etapa.
:::

O OneUptime confere os números de uma regra quando você a salva:

| Configuração | Precisa ser |
| --- | --- |
| **Limite da taxa de consumo** | Maior que 0. |
| **Janela curta (minutos)** | Maior que 0. |
| **Janela longa (minutos)** | Mais longa que a janela curta. |
| **Supressão de novo disparo (minutos)** | 0 ou mais. Vazio significa a duração da janela longa. |
| **Mínimo de requisições** | Um número inteiro, 0 ou mais. Vazio significa sem mínimo. |
| **Mínimo de eventos** | Um número inteiro, 0 ou mais. Vazio significa sem mínimo. |

Toda resposta a **Quando dispara** abre algo. A API recusa uma regra que não criaria nenhum alerta nem declararia nenhum incidente, porque seria verificada a cada avaliação sem nunca declarar nada.

A tabela de regras mostra, para cada regra, o limite, as janelas e a supressão, o que ela declara (e se o alerta ou o incidente só se resolve à mão, ou é privado), as severidades, as políticas de plantão, os proprietários e os rótulos. Em um SLO de requisições, ela também mostra o mínimo de cada regra abaixo das janelas dela.

> [!TIP]
> Um bom ponto de partida: mantenha as três regras padrão, envie a regra de consumo rápido para a política de plantão que aciona as pessoas, com severidade alta, deixe a regra de consumo lento gerar um alerta de severidade mais baixa para o horário comercial e deixe a regra de vazamento lento como um ticket para a equipe responsável. Se sua equipe trabalha com incidentes, escolha **Declarar um incidente** para a regra de consumo rápido, ou **Ambos** para receber também um alerta.

## O que uma regra declara

|  | **Alerta** | **Incidente** |
| --- | --- | --- |
| Aberto por | **Criar um alerta**, o padrão, ou **Ambos** | **Declarar um incidente** ou **Ambos** |
| O que é | O sinal leve: vai para a lista de alertas. | O sinal pesado: recebe um número de incidente e inicia todo o fluxo de resposta. |
| Título e descrição | Os próprios, ou o texto padrão | Os próprios, ou o texto padrão |
| Severidade | **Severidade do alerta**: a mais alta do projeto, se vazia | **Severidade do incidente**: a mais alta do projeto, se vazia |
| Escalonamento | **Políticas de plantão do alerta** | **Políticas de plantão do incidente** |
| Proprietários e rótulos | **Proprietários do alerta** e **Rótulos de alerta** | **Proprietários do incidente** e **Rótulos de incidentes** |
| Privado | Desligado | Desligado |
| Resolução automática | Ligada | Ligada |
| Páginas de status | Nunca publicado | Nunca publicado |

Como cada um é configurado separadamente, você pode enviar um alerta curto para a escala da equipe responsável e um incidente detalhado para a sua escala de incidentes graves. Eles também vivem separados: cada um é deduplicado, resolvido e suprimido por conta própria, então resolver o incidente não zera a supressão do alerta, nem o contrário.

### O SLO é um recurso afetado

Cada alerta e incidente que uma regra de taxa de consumo cria lista seu SLO em **Recursos afetados** e leva a ele. O filtro **Recursos afetados** das listas de alertas e incidentes os limita a um SLO, e as páginas **Alertas** e **Incidentes** do SLO os listam, com selos no menu lateral que contam os abertos. O OneUptime cria esse vínculo sozinho, e editar o alerta ou o incidente nunca o remove.

### Incidentes de taxa de consumo ficam internos

Um orçamento de erros sendo consumido rápido é um sinal para a engenharia, não uma queda declarada. Um incidente de taxa de consumo nunca é mostrado nas páginas de status e nunca avisa os assinantes das páginas de status. Ele também não é vinculado a nenhum monitor, porque resolvê-lo reescreveria o próprio histórico de status dos monitores a partir do qual o SLO é medido.

Se você resolver um incidente desses à mão, nada o declara de novo até o consumo se recuperar e a regra disparar de verdade outra vez, então você nunca fica brigando com a regra enquanto trabalha em um incidente.

## O que cada alerta e incidente diz

Regras novas começam com o título e a descrição padrão, tanto no alerta quanto no incidente. Esvazie um título ou uma descrição para voltar ao texto padrão. O título padrão é:

```text
SLO burn rate: {{sloName}} — {{ruleName}}
```

A descrição padrão nomeia a regra, informa a taxa de consumo das duas janelas em relação ao limite e o orçamento de erros restante.

Para escrever os seus, use variáveis de modelo no título, na descrição e nas notas de correção. Cada um desses campos as lista em **Variáveis de modelo**: clique em uma para inseri-la onde está o cursor, ou digite `{{` no campo e escolha uma. A descrição e as notas de correção também têm **Inserir variável** na barra de ferramentas. As variáveis são preenchidas quando a regra dispara:

| Variável | O que contém | Exemplo |
| --- | --- | --- |
| `{{sloName}}` | Nome do SLO. | `Checkout availability` |
| `{{sloId}}` | ID do SLO. | `b7f4c2d8-1f3e-4a5b-9c6d-7e8f9a0b1c2d` |
| `{{sloLink}}` | Link para o SLO no painel do OneUptime. | `https://oneuptime.com/dashboard/project-id/slos/slo-id` |
| `{{sloStatus}}` | Status do SLO depois desta avaliação. | `At Risk` |
| `{{ruleName}}` | Nome da regra de taxa de consumo que disparou. | `Fast burn` |
| `{{burnRateThreshold}}` | O limite de taxa de consumo da regra (um múltiplo do ritmo sustentável). | `14.4` |
| `{{longWindowBurnRate}}` | Taxa de consumo medida na janela longa da regra. | `21.5` |
| `{{shortWindowBurnRate}}` | Taxa de consumo medida na janela curta da regra. | `36` |
| `{{longWindowInMinutes}}` | Duração da janela longa da regra, em minutos. | `60` |
| `{{shortWindowInMinutes}}` | Duração da janela curta da regra, em minutos. | `5` |
| `{{targetPercentage}}` | A meta do SLO, em porcentagem. | `99.9` |
| `{{currentSliPercentage}}` | O SLI medido na janela de conformidade do SLO, em porcentagem. | `99.87` |
| `{{errorBudgetRemainingPercentage}}` | Parcela do orçamento de erros ainda disponível, em porcentagem. Negativa quando o orçamento foi ultrapassado. | `42.5` |
| `{{errorBudgetRemaining}}` | Orçamento de erros ainda disponível, como duração ou, em um SLO de requisições, como as requisições com falha ou lentas que ele ainda permite. Começa com um sinal de menos quando o orçamento foi ultrapassado. | `18m 22s` |
| `{{errorBudgetRemainingMinutes}}` | Orçamento de erros ainda disponível, em minutos. Vazio em um SLO de requisições, cujo orçamento é contado em requisições. | `18.37` |
| `{{windowDescription}}` | A janela de conformidade do SLO, por extenso. | `rolling 30-day window` |
| `{{policyTier}}` | Nome do nível da política de orçamento de erros em que o SLO está após esta avaliação. "None" quando não está em nenhum nível. | `Reliability first` |
| `{{policyTierThresholdPercentage}}` | Limite de orçamento restante desse nível, como porcentagem. Vazio quando o SLO não está em nenhum nível. | `25` |
| `{{policyTierWhatWeDo}}` | O que a equipe combinou fazer nesse nível, como está escrito no nível. Vazio quando o SLO não está em nenhum nível. | `Only reliability work and critical fixes ship.` |

Por exemplo, o título `{{ruleName}}: {{sloName}} is burning {{longWindowBurnRate}}x` vira `Fast burn: Checkout availability is burning 21.5x`.

:::details Como as variáveis são preenchidas
- Os números são arredondados para duas casas decimais.
- Espaços dentro das chaves não atrapalham: `{{ sloName }}` funciona.
- Uma variável escrita errado fica exatamente como está, para que um erro de digitação apareça no alerta em vez de sumir sem avisar.
- Os títulos podem ter 500 caracteres, e as descrições e as notas de correção 50.000. Um título que passa de 500 caracteres depois de preencher as variáveis é colocado em uma linha e encurtado com reticências, para que o alerta ou o incidente seja criado mesmo assim.
- Se o link para o SLO não puder ser montado quando a regra dispara, `{{sloLink}}` fica vazio e o alerta ou o incidente é criado mesmo assim.
:::

## Proprietários, rótulos e privacidade

- **Proprietários do alerta** e **Proprietários do incidente** são pessoas e equipes, escolhidas em uma única lista com **Adicionar proprietário**. Eles são adicionados ao alerta ou ao incidente assim que ele é criado, e são notificados. As pessoas precisam ser membros do projeto.
- **Adicionar proprietários do SLO como proprietários** também adiciona os proprietários do SLO, seus usuários proprietários e os membros das equipes proprietárias, a tudo o que a regra cria. Os proprietários do SLO já ficam sabendo das mudanças de status do próprio SLO, então isso pode avisá-los duas vezes. Fica desligado por padrão.
- Cada proprietário é adicionado uma vez: um usuário que já é proprietário do alerta ou do incidente, por exemplo pelas regras de proprietários do projeto, ou que está em uma equipe proprietária adicionada, não é adicionado de novo.
- **Rótulos de alerta** e **Rótulos de incidentes** são adicionados ao alerta ou ao incidente, para que filtros, regras de proprietários e regras de notificação do workspace possam corresponder a eles.
- Um alerta ou incidente privado só é visível para seus proprietários, para os Administradores do projeto e para os Proprietários do projeto.

Rótulos, equipes proprietárias e políticas de plantão precisam pertencer ao projeto do SLO.

## Resolução e supressão de novos disparos

- **A resolução segue a janela longa.** Com a resolução automática ligada (o padrão), o OneUptime resolve o alerta e o incidente de uma regra assim que a taxa de consumo da janela longa cai abaixo do limite. Resolver pela janela curta faria tudo oscilar: uma queda intermitente se resolveria depois de cinco minutos tranquilos e acionaria as pessoas de novo a noite inteira.
- **Resolução automática desligada.** Desligue **Resolver alerta automaticamente** ou **Resolver incidente automaticamente** e esse registro fica aberto até alguém resolvê-lo, mesmo depois que o consumo se recuperou. A regra não abre outro por cima, e depois que ele é resolvido à mão e a janela longa está abaixo do limite, a regra pode disparar de novo após a supressão.
- **Supressão de novos disparos.** Depois que um registro é resolvido, a regra não declara de novo esse tipo de registro durante o período de supressão, por padrão a duração da janela longa. Assim, um sistema em recuperação tem tempo de se recuperar sem acionar ninguém pelo ruído que sobra. Slow leak é criada com 24 horas em vez da sua janela longa de 3 dias, então um vazamento que volta é informado de novo no dia seguinte.

Algumas mudanças sempre resolvem o que uma regra abriu, não importa o que digam as configurações de resolução automática dela, para que nada continue escalando por uma regra que não pode mais justificar isso:

- mudar **Quando dispara** para tirar o alerta ou o incidente fecha o que essa saída tinha aberto;
- desligar a regra ou excluí-la;
- desligar a avaliação do SLO, arquivar o SLO ou excluí-lo;
- o SLO passar para **Aguardando**, **Pausado** ou **Mal configurado**, porque então ele não mede nada;
- a regra perder o limite ou as janelas, ou o SLO deixar de ter uma janela longa completa de histórico.

## Manutenção programada

Enquanto um monitor do SLO está em um evento de manutenção em andamento, as regras de taxa de consumo dele não geram alertas nem declaram incidentes: trabalho planejado não deve acionar ninguém. O que as regras já abriram ainda se resolve como sempre. O tempo continua contando no orçamento de erros, conforme os status de indisponibilidade do SLO, quando o evento coloca os monitores dele em um status próprio (**Alterar status do monitor para**). Um evento que não os coloca em nenhum deixa o tempo deles de fora do SLO, como o tempo com o monitoramento desligado: ele nem gasta o orçamento nem conta como bom.

## O feed do SLO

O **Feed** do SLO publica cada alerta que uma regra gera e cada incidente que ela declara, com um link e as taxas de consumo que o explicam, e quando cada um é resolvido, automaticamente ou à mão. Um registro que a regra retoma porque ainda estava aberto não é publicado duas vezes. Criar, editar e excluir uma regra também é publicado, e registrado nos **Registros de auditoria** do SLO. Veja [Feed e registros de auditoria de SLO](/docs/slo/feed-and-audit-logs).

## Solução de problemas

:::details Uma regra não disparou logo depois que o SLO foi criado
Uma regra só dispara quando o SLO tem uma janela longa completa de histórico de monitoramento: uma hora para a regra de consumo rápido padrão, seis horas para a de consumo lento e três dias para a de vazamento lento, ou um décimo da janela do SLO quando ela tem menos de 30 dias.
:::

:::details Um alerta foi resolvido enquanto a queda continuava
A resolução automática segue a janela longa: assim que a taxa de consumo da janela longa cai abaixo do limite, o alerta é resolvido. Dê à regra uma janela longa maior, ou desligue **Resolver alerta automaticamente** e resolva o alerta à mão.
:::

:::details Nada disparou durante um evento de manutenção
As regras de taxa de consumo ficam em silêncio enquanto algum dos monitores do SLO está em um evento de manutenção em andamento. A indisponibilidade continua contando no orçamento quando o evento coloca os monitores dele em um status próprio; sem nenhum, o tempo deles fica de fora do SLO.
:::

:::details Existe um número mínimo de amostras?
Não para SLOs medidos pela disponibilidade dos monitores. A disponibilidade é medida em segundos, então cada segundo da janela é uma amostra e não há um caso de pouco tráfego contra o qual se proteger. A regra de um SLO de requisições tem um: defina o **Mínimo de requisições** dela, e a regra ignora uma janela longa com menos requisições do que isso, para que uma hora tranquila com uma requisição com falha em cinco não acione ninguém.
:::

## Próximos passos

:::cards
- [Orçamentos de erros](/docs/slo/error-budget): O que é o orçamento e quanto ele dura.
- [Política de orçamento de erros](/docs/slo/error-budget-policy): Aja conforme o orçamento que resta, nível por nível.
- [Regras de escalonamento](/docs/on-call/escalation-rules): Quem é acionado, e em que ordem.
- [Feed e registros de auditoria de SLO](/docs/slo/feed-and-audit-logs): Cada alerta e incidente que uma regra gera.
:::
