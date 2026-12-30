# NeuVector

Receba alertas de tempo de execução de contêineres e relatórios de varredura de CVE do [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) em Eventos de segurança do OneUptime assim que acontecem, vincule as descobertas aos clusters e nós do Kubernetes que você monitora e coloque contêineres comprometidos em quarentena a partir de Playbooks de segurança. O webhook JSON do NeuVector envia eventos de saída por HTTPS para uma conexão do NeuVector usando HTTP Basic Auth, portanto nada é consultado periodicamente e o seu controlador nunca precisa de acesso de entrada pela internet, a menos que você ative a quarentena de contêineres.

:::cards
- [Configurar a conexão](#configurar-a-conexão): Crie uma conexão do NeuVector, configure o webhook JSON dela e associe Response Rules.
- [O que é recebido](#o-que-é-recebido): Como ameaças, incidentes, violações, relatórios de CVE e descobertas de conformidade do NeuVector são mapeados para eventos OCSF e Risco de entidades.
- [Colocar contêineres em quarentena com playbooks](#colocar-contêineres-em-quarentena-com-playbooks): Isole contêineres e pods do Kubernetes comprometidos com aprovação, Entidades protegidas e liberação em um clique.
- [Solução de problemas](#solução-de-problemas): O que cada erro significa e como corrigi-lo.
:::

## Como funciona

```mermaid title="De um evento do NeuVector a um caso de segurança e quarentena"
flowchart TB
    nv["NeuVector gera alerta<br/>ou relatório de CVE"] --> rule["Response Rule aciona<br/>o webhook oneuptime"]
    rule --> ingest["POST para o OneUptime<br/>com Basic Auth"]
    ingest --> event["Salvo em OCSF,<br/>vinculado ao cluster"]
    event --> play["Abre caso ou atualiza<br/>Risco de entidades"]
```

As Response Rules do NeuVector enviam eventos de segurança correspondentes e relatórios de varredura de CVE por meio de um webhook JSON para a ingestão de Eventos de segurança do OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Como os webhooks do NeuVector se autenticam com HTTP Basic Auth em vez de cabeçalhos personalizados, o OneUptime aceita o nome de usuário `oneuptime` com a sua chave de ingestão de telemetria de servidor como senha, mantendo o segredo fora da URL.

- Ameaças em tempo de execução, incidentes, violações de política de rede e eventos negados de admission control são salvos como eventos [OCSF](https://schema.ocsf.io/) Detection Finding (classe `2004`) e abrem casos a partir da gravidade definida em **Abrir casos a partir de** da conexão.
- Relatórios de varredura de CVE (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) são salvos como eventos Vulnerability Finding (classe `2002`). Eles não abrem um caso ruidoso a cada varredura; em vez disso, adicionam pontos de risco uma vez por tipo de relatório ao **Risco de entidades** do nó afetado, de modo que CVEs de alta gravidade se combinam com alertas em tempo de execução para abrir um caso quando o risco ultrapassa o seu limite.
- Violações de conformidade são salvas como eventos Compliance Finding (classe `2003`) e alimentam **Risco de entidades** da mesma maneira.
- Os eventos `Container.Quarantined` e `Container.Unquarantined` são salvos como eventos Informational e nunca abrem casos, evitando ciclos de retroalimentação quando o OneUptime coloca um workload em quarentena.

## Antes de começar

- No OneUptime, a função Proprietário do projeto, Administrador do projeto ou Administrador de segurança. As funções Membro de segurança e Visualizador de segurança veem as conexões, mas não podem alterá-las.
- NeuVector 5.x (escrito com base no NeuVector v5.7.0) com acesso a `Settings > Configuration > Webhooks` e `Policy > Response Rules`.
- HTTPS de saída do controlador do NeuVector para a sua instalação do OneUptime.
- Para também colocar contêineres em quarentena a partir de playbooks: o OneUptime precisa alcançar a API REST do controlador NeuVector (normalmente porta `10443`) e ter uma chave de API do NeuVector (ou conta de usuário) com permissão para visualizar e colocar workloads em quarentena.

## Configurar a conexão

:::steps
### Adicionar a conexão no OneUptime

Abra **Produtos → Eventos de segurança → Conexões** (`/dashboard/{projectId}/security-events/connections`), clique em **Adicionar conexão**, escolha **NeuVector** e clique em **Próximo**. Para receber somente alertas e relatórios de CVE, deixe todas as configurações do controlador vazias; para ativar a quarentena de contêineres, preencha as configurações do controlador abaixo.

### Testar antes de salvar

Clique em **Testar estas configurações** em **Testar antes de salvar**. Sem uma URL do controlador definida, o teste confirma o modo somente envio sem fazer requisições de saída. Com uma URL do controlador definida, o OneUptime verifica conectividade, validação TLS, autenticação e acesso de leitura aos workloads. Clique em **Próximo**, dê um **Nome** à conexão na etapa **Alertas**, escolha **Abrir casos a partir de** e salve.

### Adicionar o webhook JSON no NeuVector

Salvar a conexão abre **Enviar alertas** (que você pode reabrir pela linha da conexão). Escolha uma chave de ingestão de servidor, depois no console do NeuVector abra `Settings > Configuration > Webhooks`, clique em `Add`, ative `Use Basic Auth` e informe:

| Campo do NeuVector | Valor |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Sua chave de ingestão de telemetria de servidor do OneUptime |

### Associar Response Rules

Abra `Policy > Response Rules` e adicione regras cujas `Actions` incluam `webhook` apontando para `oneuptime`:

- Regra `Security Event`: corresponde a ameaças em tempo de execução, incidentes de processo/arquivo/privilégio e violações de política de rede.
- Regra `CVE Report` (opcional): encaminha relatórios de varredura de vulnerabilidades de contêineres, hosts, registros e plataforma.

Assim que um evento correspondente dispara, **Enviar alertas** informa o horário de chegada e leva diretamente para **Ver alertas**.
:::

| Configuração | O que informar |
| --- | --- |
| **URL do controlador** | Apenas para colocar contêineres em quarentena: onde o OneUptime acessa a API REST do controlador NeuVector via `https` (normalmente porta `10443`), como `https://neuvector-controller.example.com:10443`. |
| **Nome de usuário** | Em **Mais campos**, opcional: apenas ao entrar com uma conta de usuário do NeuVector em vez de uma chave de API. Requer uma função autorizada a colocar workloads em quarentena. |
| **Chave de API** | Apenas para colocar contêineres em quarentena: uma chave de API do NeuVector no formato `name:secret` com permissão para visualizar e colocar workloads em quarentena. Recomendada em vez de nome de usuário e senha; criptografada em repouso e nunca devolvida pela API. |
| **Senha** | Em **Mais campos**, opcional: a senha da conta de usuário do NeuVector acima, quando não estiver usando uma chave de API. Criptografada em repouso e nunca devolvida pela API. |
| **Certificado da CA** | Em **Mais campos**, opcional: o certificado da CA do seu cluster ou da sua CA privada em formato PEM quando ela assinou o certificado do controlador. O OneUptime verifica o certificado TLS do controlador com ele e nunca pula a verificação TLS. |

## O que é recebido

Cada evento do NeuVector é salvo com fornecedor e produto `NeuVector` e mapeado para OCSF:

| Payload do NeuVector | Classe OCSF | Abre casos | Alimenta o Risco de entidades |
| --- | --- | --- | --- |
| Ameaças (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Em **Abrir casos a partir de** | Sim |
| Incidentes em tempo de execução (processo, privilégio, arquivo, túnel, pacote) | Detection Finding (`2004`) | Em **Abrir casos a partir de** | Sim |
| Violações de política de rede (`policy_action`) | Detection Finding (`2004`) | Em **Abrir casos a partir de** | Sim |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Em **Abrir casos a partir de** | Sim |
| Relatórios de varredura de CVE (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Pelo limite de Risco de entidades | Sim (uma vez por tipo de relatório) |
| Violações de conformidade (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Pelo limite de Risco de entidades | Sim (uma vez por tipo de verificação) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Nunca | Não |
| `Exposure.Report` (se encaminhado via syslog JSON) | Network Activity (`4001`, Informational) | Nunca | Não |

Cada evento se vincula à infraestrutura que o OneUptime já monitora:

- `host_name` preenche **Host de origem** e **Host de destino**, vinculando diretamente a **Hosts**, **Nós do Kubernetes** e **Risco de entidades** do OneUptime.
- `cluster_name` é salvo em observáveis e em `k8s.cluster.name`, vinculando ao seu **Cluster Kubernetes** e a qualquer **Incidente** que o afete.
- Workloads de contêineres e pods são anexados como entidades **Contêiner** no formato `<namespace>/<workload_name>` (ou `<workload_name>` para contêineres avulsos), de modo que os casos são agrupados por pod comprometido em vez de mesclar pods não relacionados no mesmo nó.
- IDs de CVEs críticas e altas dos relatórios de varredura são salvos nos atributos `neuvector.cve.*` e em observáveis para que você possa pesquisar qualquer CVE entre os clusters.

## Colocar contêineres em quarentena com playbooks

Quando a sua conexão do NeuVector tem uma **URL do controlador** e credenciais configuradas, os Playbooks de segurança podem isolar e liberar contêineres comprometidos:

- **Colocar o contêiner em quarentena no NeuVector** — resolve a entidade **Contêiner** do caso no NeuVector e chama `PATCH /v1/workload/{id}` com `{"config": {"quarantine": true}}`, bloqueando todo o tráfego de rede de entrada e saída desse pod. Por ser uma ação disruptiva, aguarda aprovação por padrão.
- **Liberar o contêiner no NeuVector** — remove a quarentena (`{"config": {"quarantine": false}}`), também disponível como ação de desfazer **Liberar** em um clique diretamente na execução do playbook.

Comportamentos de segurança importantes:

- **Somente contêineres e pods:** a API REST do NeuVector coloca em quarentena workloads de contêineres e pods, não nós worker do Kubernetes nem hosts Linux. Alertas apenas de host nunca são enviados para quarentena no NeuVector.
- **Resolução do contêiner de pod:** no Kubernetes, o NeuVector só aceita quarentena no contêiner do pod (`share_ns_with` vazio). Se um ID de contêiner apontar para um contêiner de aplicativo filho, o OneUptime segue `share_ns_with` automaticamente para colocar o contêiner do pod em quarentena.
- **Proteção contra ambiguidade:** se um nome simples de contêiner sem namespace corresponder a vários pods em execução em namespaces diferentes, o OneUptime recusa adivinhar e falha a etapa de forma clara em vez de colocar o pod errado em quarentena.
- **Entidades protegidas:** adicione namespaces ou workloads críticos em **Eventos de segurança → Entidades protegidas** com o tipo **Contêiner** (por exemplo `kube-system/*` ou `neuvector/*`) para que os playbooks nunca os coloquem em quarentena.

## Solução de problemas

| Sintoma | Causa e solução |
| --- | --- |
| O webhook retorna HTTP `401` | Verifique se `Use Basic Auth` está ativado no NeuVector com o nome de usuário `oneuptime` e uma chave ativa de ingestão de telemetria de servidor como senha. |
| O webhook retorna HTTP `400` | Confirme se a URL inclui `?connection=<id>&format=neuvector` copiada de **Enviar alertas**, e se o campo `Type` do webhook no NeuVector está definido como `JSON`. |
| O teste do controlador falha com erro de certificado não confiável | Controladores NeuVector normalmente usam um certificado autoassinado ou assinado pela CA do cluster na porta `10443`. Cole o certificado da CA emissora (PEM) em **Mais campos → Certificado da CA**. |
| A quarentena retorna HTTP `401` ou `403` | Confirme se a **Chave de API** está no formato `name:secret`, não expirou e pertence a uma função do NeuVector autorizada a visualizar e colocar workloads em quarentena. |
| A quarentena informa que o workload não pode ser colocado em quarentena | Pods em rede do host (`hostNetwork: true`) e os próprios contêineres de sistema do NeuVector têm `cap_quarantine: false` no NeuVector e não podem ser colocados em quarentena. |

:::details O NeuVector envia os alertas, mas nenhum é salvo
O OneUptime salva o que o NeuVector envia dentro da própria requisição que o traz, com ou sem workers em segundo plano: nada é salvo depois. Quando não consegue salvar um alerta, ele responde `503` com `Retry-After`, e **Testar conexão** mostra uma verificação **Security event storage** que falhou. Em uma instalação auto-hospedada, verifique se o ClickHouse está rodando e se o aplicativo consegue alcançá-lo.
:::

## Próximos passos

:::cards
- [Eventos de segurança](/docs/telemetry/security-events): Pesquise, correlacione e alerte sobre o que o NeuVector envia.
- [Casos de segurança](/docs/telemetry/security-cases): Trabalhe nos casos que as detecções do NeuVector abrem, e coloque contêineres em quarentena a partir de playbooks.
- [Visão geral das integrações](/docs/integrations/index): As outras ferramentas que você pode conectar.
:::
