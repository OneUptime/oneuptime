# Conectar uma conta de nuvem

Conecte uma conta da AWS, uma assinatura do Azure ou um projeto do Google Cloud pelo painel, e o OneUptime lista cada recurso dela, lê as principais métricas deles e diz como cada um está, registra o que mudou neles e o que o seu provedor de nuvem diz sobre a integridade deles, e lê quanto a conta custa e como poderia custar menos. Você executa um comando no terminal do navegador da sua nuvem e cola o que ele exibe: não há coletor para rodar nem nada para instalar.

:::cards
- [Amazon Web Services](#amazon-web-services): Uma função do IAM com a qual o OneUptime faz login, ou uma chave de acesso.
- [Microsoft Azure](#microsoft-azure): Um aplicativo com as funções Monitoring Reader e Cost Management Reader.
- [Google Cloud](#google-cloud): Uma conta de serviço com seis papéis somente leitura.
- [O que o OneUptime lê](#o-que-o-oneuptime-lê): Recursos, métricas, alterações, eventos de integridade e custos, com que frequência e quanto custa lê-los.
- [Custos e economias da nuvem](/docs/telemetry/cloud-costs): Quanto custa cada conta, as formas de gastar menos e orçamentos que alertam.
- [Transmitir métricas e logs do CloudWatch](/docs/telemetry/cloud-streaming): Cada métrica em minutos, e o CloudWatch Logs, pelo Amazon Data Firehose.
- [Transmitir métricas e logs do Azure Monitor](/docs/telemetry/cloud-streaming-azure): As métricas principais em minutos, e os logs de recursos, lidos de hubs de eventos da sua assinatura.
- [Transmitir logs do Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): Cada log assim que é gravado, enviado pelo Pub/Sub.
- [Segurança de dados](#segurança-de-dados): O que a conexão permite que a Segurança de dados leia, e o que cada nível acrescenta ao comando.
- [Ações de economia](#ações-de-economia): O acesso restrito com que o OneUptime aplica as economias que você aprova.
- [Permitir que a IA corrija problemas](#permitir-que-a-ia-corrija-problemas): Mais um comando, e o OneUptime AI pode corrigir o que encontra.
:::

## Como funciona

```mermaid title="Da sua nuvem aos recursos de nuvem"
flowchart TB
    cmd["Um comando no<br/>terminal da sua nuvem"] --> access["Acesso somente leitura"]
    access --> ou["O OneUptime o lê<br/>a cada poucos minutos"]
    ou --> res["Recursos de nuvem"]
    ou --> met["Métricas"]
    ou --> chg["Alterações e eventos<br/>de integridade"]
```

- **O acesso só pode ler.** O comando cria um acesso que lê os seus recursos e como estão configurados, as métricas deles, o que mudou, os eventos de integridade do seu provedor e quanto a conta custa, e nada mais: as ações listadas abaixo na AWS, as funções **Monitoring Reader** e **Cost Management Reader** no Azure, com **Reservations Reader** e **Savings plan Reader** quando um administrador global as concede, e seis papéis de leitura no Google Cloud. O OneUptime nunca lê dados ou segredos com ele, exceto linhas de log quando você deixa a IA ler os logs de uma conta e amostras de conteúdo quando você as ativa para a [Segurança de dados](#segurança-de-dados). Exclua-o para cortar o acesso do OneUptime.
- **O OneUptime lê de forma programada.** A cada 5 minutos para o Azure e o Google Cloud, e a cada 10 minutos para a AWS, a menos que você escolha outro intervalo ao conectar. Cada leitura também registra o que mudou desde a anterior, e a cada 30 minutos uma leitura lista todos os recursos de novo.
- **Os registros exigem mais uma etapa.** Nenhuma nuvem permite ler seus registros como suas métricas são lidas: eles chegam por um fluxo que você configura na nuvem e que sua nuvem cobra. Assim que uma conta é conectada, o OneUptime diz o que ela coleta e oferece **Configurar os registros**, e em **Nuvem → Conectar** a linha **Registros** de cada conexão diz se os registros chegam, com **Configurar os registros** ao lado enquanto não chegam.
- **Cada recurso tem uma página própria.** Os recursos aparecem em **Nuvem → Todos os recursos** com a integridade, as principais métricas, os responsáveis e os rótulos. A página de um recurso listado também mostra os **Recursos conectados** (onde ele é executado, o que lhe envia tráfego), os endpoints, tags e configurações, e os **Incidentes**, **Alertas** e **Alterações** dele. Pesquise na lista um endereço IP ou um nome de host, ou parte dele, para ver qual recurso responde nele.
- **Cada conta tem uma página própria.** As contas aparecem em **Nuvem → Contas** com os recursos por tipo e região, os **Custos**, as **Alterações** e uma **Topologia** de como os recursos se encaixam.
- **A Nuvem abre na sua visão geral.** **Nuvem → Visão geral** lista os recursos que precisam de atenção e por quê, quanto as contas custam este mês e quanto as suas nuvens dizem que daria para economizar. [Custos e economias da nuvem](/docs/telemetry/cloud-costs) explica como custos, economias e orçamentos são lidos. Quando as suas contas executam apps em plataformas de aplicativos gerenciadas, o cartão **Plataformas de aplicativos** conta os ambientes e os apps delas, e cada contagem abre essa lista em Plataformas de aplicativos, já filtrada por essas contas.
- **O OneUptime AI lê o que mudou.** Uma investigação de um incidente ou alerta vinculado a um recurso de nuvem lê primeiro as alterações desse recurso e lê de novo o log de atividades da conta ao começar.

## Antes de começar

- **Um Proprietário do projeto, um Administrador do projeto ou um Administrador da nuvem.** Só eles podem conectar, testar e editar contas de nuvem.
- **O terminal da sua nuvem** (AWS CloudShell, Azure Cloud Shell ou Google Cloud Shell), com login de alguém que possa criar uma função ou um usuário do IAM, um registro de aplicativo ou uma conta de serviço.

## Amazon Web Services

:::steps
### Abrir o formulário da AWS

Vá para **Nuvem → Conectar** e escolha **Amazon Web Services**.

### Executar o comando no AWS CloudShell

Escolha como o OneUptime faz login. Uma **Função do IAM** é o caminho recomendado: nada secreto é armazenado, e você pode excluir a função a qualquer momento. O formulário mostra o comando escrito para o seu projeto: ele cria uma função que confia na conta da AWS do OneUptime com o ID externo do seu projeto e exibe o ARN da função.

Em **O que ler**, escolha esta conta ou todas as contas da sua AWS Organization. Execute o comando da organização na conta de gerenciamento dela: ele adiciona um StackSet que coloca a mesma função em cada conta, agora e à medida que contas entram, e permite que a função da conta de gerenciamento liste as contas. Uma conexão lê até 50 contas.

Use uma **Chave de acesso** quando uma função não for possível: ela lê apenas a própria conta. Este comando cria um usuário com as mesmas permissões e exibe a chave dele:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Colar o que o comando da AWS exibiu

Cole tudo o que o comando exibiu em **O que o comando exibiu**. O OneUptime extrai o ARN da função, ou o ID da chave de acesso e o segredo dela.

### Testar e conectar a AWS

O OneUptime testa a conexão assim que esta etapa abre: ele faz login, conta os recursos que encontra e informa quanto custa lê-los. Selecione **Conectar** para salvar.
:::

A função e o usuário podem fazer isto, e nada mais:

| Para que o OneUptime os usa | Ações |
| --- | --- |
| Encontrar os recursos que informam métricas e ler as métricas deles | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Nomear cada recurso e ler as tags dele | `tag:GetResources`, `iam:ListAccountAliases` |
| Listar cada recurso e como está configurado, pelo Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Ler o que mudou: os eventos de gerenciamento da conta | `cloudtrail:LookupEvents` |
| Ler os próprios eventos de integridade da AWS para a conta | `health:DescribeEvent*` |
| Ler quanto a conta custa, pelo Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| Ler as formas de gastar menos, pelo Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| Ler o status atual e os eventos recentes de um recurso durante uma investigação | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| Ler as cotas da conta durante uma investigação | `servicequotas:ListServiceQuotas` |
| Ler linhas de log, só quando você deixa a IA ler os logs de uma conta | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| Listar as contas da organização, a partir da conta de gerenciamento dela | `organizations:ListAccounts` |

`apigateway:GET` só é permitido nas definições das próprias APIs, nunca nas chaves delas, e só a função da conta de gerenciamento pode listar as contas da organização. As leituras do Cost Explorer são permitidas como três famílias de ações `Get`, de custos, Savings Plans e reservas, que não mudam nada: nem a função nem o usuário podem comprar, renovar ou devolver um compromisso. O AWS Health responde apenas a contas com um plano de suporte Business, Enterprise On-Ramp ou Enterprise: sem um, o OneUptime pergunta de novo um dia depois.

Em cada região, o OneUptime lista as instâncias e volumes do EC2, as VPCs, as sub-redes e os grupos de segurança, os gateways NAT, os grupos do Auto Scaling, os balanceadores de carga (Application, Network, Gateway e Classic), os clusters do EKS, os clusters e serviços do ECS, as funções do Lambda, os bancos de dados do RDS, o ElastiCache, as filas do SQS, os tópicos do SNS, as tabelas do DynamoDB, os streams do Kinesis, as máquinas de estado do Step Functions, as APIs do API Gateway, os sistemas de arquivos do EFS, os domínios do OpenSearch, os serviços do App Runner, os ambientes do Elastic Beanstalk, as ACLs da web do WAF, os firewalls do Network Firewall, os grupos de usuários do Cognito, as APIs GraphQL do AppSync e os endpoints do SageMaker, com suas tags, as distribuições do CloudFront e as ACLs da web delas uma única vez, em us-east-1, e os aceleradores do Global Accelerator uma única vez, em us-west-2. Também registra como eles se conectam: a sub-rede e a VPC em que cada recurso é executado e os grupos de segurança que o protegem, para onde cada balanceador de carga envia o tráfego, e a rede e as instâncias de nó de cada cluster do EKS. Uma função criada antes de o OneUptime listar um tipo continua sendo lida sem ele, e sem aviso: execute o comando de novo para listar esse tipo também, como as sub-redes, os grupos de segurança e os clusters do EKS, ou as ACLs da web, os firewalls, os aceleradores, os grupos de usuários, as APIs GraphQL e os endpoints, que então passam a ser listados antes mesmo de reportarem uma métrica.

O OneUptime só faz login em uma função quando a política de confiança dela exige o ID externo do seu projeto, com a condição `sts:ExternalId` que o comando escreve. Antes de ler qualquer coisa por meio de uma função, e de novo a cada dia, o OneUptime faz login uma vez com um ID externo que nenhum projeto tem: a AWS recusar esse login é a aprovação, por isso o CloudTrail da função mostra um `AccessDenied` do OneUptime cerca de uma vez por dia, não importa quantos servidores do OneUptime a leiam. Uma função que deixa esse login passar permitiria que qualquer projeto que conheça o ARN dela lesse a sua conta por meio do OneUptime, por isso o OneUptime a recusa, não lê nada por meio dela e diz qual condição adicionar.

> [!NOTE]
> Em um OneUptime auto-hospedado, o caminho da **Função do IAM** precisa de uma identidade da AWS própria do OneUptime que possa chamar `sts:AssumeRole`: a função do IAM com que o servidor roda (a função dos seus pods no Amazon EKS, definida em `serviceAccount.annotations` do chart do Helm, sua função de tarefa no Amazon ECS ou seu perfil de instância no Amazon EC2), ou a chave de um usuário do IAM em `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` e `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, usada sempre que estiver definida. Sem nenhuma das duas, o formulário oferece uma **Chave de acesso**.

## Microsoft Azure

:::steps
### Abrir o formulário do Azure

Vá para **Nuvem → Conectar** e escolha **Microsoft Azure**.

### Executar o comando no Azure Cloud Shell

O comando cria um aplicativo com as funções **Monitoring Reader** e **Cost Management Reader** na sua assinatura atual, tenta dar a ele **Reservations Reader** e **Savings plan Reader** no locatário, para listar as reservas e os planos de economia dele, o que só um administrador global com acesso elevado pode conceder (para qualquer outra pessoa ele avisa que não foram concedidas e continua), e exibe os detalhes do aplicativo com a data em que o segredo expira:

```bash
SCOPE="/subscriptions/$(az account show --query id --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

Em **O que ler**, escolha em vez disso todas as assinaturas do locatário, e a função é atribuída ao grupo de gerenciamento raiz do locatário:

```bash
SCOPE="/providers/Microsoft.Management/managementGroups/$(az account show --query tenantId --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

### Colar o que o comando do Azure exibiu

Cole tudo o que o comando exibiu em **O que o comando exibiu**. O OneUptime extrai o `tenant`, o `appId`, o `password` e a data em que ele expira.

### Testar e conectar o Azure

O OneUptime testa a conexão assim que esta etapa abre. Selecione **Conectar** para salvar.
:::

Para ler mais assinaturas com o mesmo aplicativo, dê a ele as duas funções em cada uma delas:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

O OneUptime lê cada assinatura que o aplicativo pode ler, até 50, a menos que você liste algumas em **Assinaturas**. O segredo do aplicativo para de funcionar na data em que expira: a partir de 30 dias antes, cada leitura avisa sobre isso. Execute o comando de novo e cole o que ele exibe para dar a ele um novo. Uma credencial salva só é enviada para o endereço para o qual foi informada: alterar o locatário ou a nuvem dele faz com que ela seja pedida novamente.

Em cada assinatura, o OneUptime lista os recursos de cada tipo cujas métricas lê, com suas tags, regiões e grupos de recursos, e também as sub-redes de cada rede virtual e cada grupo de segurança de rede, com suas regras. Também registra como eles se conectam: a sub-rede e a rede virtual em que cada máquina virtual, interface de rede e conjunto de dimensionamento é executado e os grupos de segurança de rede que o protegem, em suas interfaces e em sua sub-rede, para onde cada balanceador de carga e cada gateway de aplicativo envia o tráfego, e a rede e os conjuntos de dimensionamento de nós de cada cluster do AKS. **Monitoring Reader** lê tudo isso, então não há mais nada a conceder.

## Google Cloud

:::steps
### Abrir o formulário do Google Cloud

Vá para **Nuvem → Conectar** e escolha **Google Cloud**.

### Executar o comando no Google Cloud Shell

Execute-o no projeto a monitorar. Ele ativa as APIs que o OneUptime lê, cria uma conta de serviço com os papéis **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** e **Compute Recommender Viewer** e exibe a chave dela:

```bash
PROJECT_ID=$(gcloud config get-value project)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

Em **O que ler**, escolha em vez disso todos os projetos da organização, e os papéis são atribuídos à organização do projeto:

```bash
PROJECT_ID=$(gcloud config get-value project)
ORG_ID=$(gcloud projects get-ancestors "$PROJECT_ID" --format="value(id)" | tail -1)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

### Colar a chave

Cole tudo o que o comando exibiu. O OneUptime lê o próprio projeto da chave e armazena a chave criptografada.

### Testar e conectar o Google Cloud

O OneUptime testa a conexão assim que esta etapa abre. Selecione **Conectar** para salvar.
:::

Para ler mais projetos com a mesma conta de serviço, dê a ela estes papéis em cada um deles e liste-os em **Projetos**:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

A conexão de uma organização lê até 50 dos projetos dela, a menos que você liste alguns em **Projetos**.

Em cada projeto, o OneUptime lista instâncias do Compute Engine, redes VPC, sub-redes e regras de firewall, balanceadores de carga com suas regras de encaminhamento e serviços de back-end, buckets do Cloud Storage, clusters do GKE, instâncias do Cloud SQL, Memorystore e Spanner, serviços do Cloud Run, Cloud Functions e tópicos e assinaturas do Pub/Sub, com seus rótulos, regiões e zonas. Ele também registra como se conectam: a sub-rede e a rede em que uma instância roda e as regras de firewall que se aplicam a ela, para onde cada balanceador de carga envia tráfego, e a rede e as VMs de nó de cada cluster do GKE. Um projeto com a Cloud Asset API desativada ainda é conectado, com um aviso que dá o comando para ativá-la: `gcloud services enable cloudasset.googleapis.com`.

O Google Cloud não tem uma API para os custos de um projeto: o OneUptime os lê da exportação da sua conta de faturamento para o BigQuery, assim que você informa a tabela dela em **Tabela da exportação de faturamento**. [Custos e economias da nuvem](/docs/telemetry/cloud-costs#google-cloud) mostra como.

## Segurança de dados

A mesma conexão pode permitir que a [Segurança de dados](/docs/data-security/index) leia os repositórios de dados da conta: os buckets, bancos de dados e data warehouses dela. Em **Mais campos**, **Segurança de dados** fica em **Desativado** até você escolher outra opção, e o comando que o formulário mostra muda junto:

| Segurança de dados | O que a Segurança de dados pode ler | O que o comando acrescenta |
| --- | --- | --- |
| **Desativado** | Nenhum dos repositórios da conta | Nada |
| **Somente configuração** | Quem pode acessar cada repositório, e como ele é criptografado, copiado em backup e registrado em logs. Nunca dados. | Na AWS, uma segunda política em linha, `OneUptimeDataSecurity`, com ações de leitura. No Azure e no Google Cloud, nada: **Monitoring Reader** e **Cloud Asset Viewer** já leem isso. |
| **Configuração e amostras de conteúdo** | Isso, e amostras de objetos e linhas, para encontrar dados sensíveis neles | Na AWS, a mesma política com `s3:ListBucket`, `s3:GetObject` e `kms:Decrypt` somente através do S3. No Azure, **Storage Blob Data Reader**. No Google Cloud, `roles/storage.objectViewer` e `roles/bigquery.dataViewer`. |

Na AWS, o comando da função acrescenta a política com mais uma linha. No nível de conteúdo, ela é:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

O IAM limita as políticas em linha de um usuário a 2.048 caracteres no total, então com uma **Chave de acesso** a política vai para um grupo, `OneUptimeDataSecurity`, ao qual o usuário é adicionado:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

No Azure, o nível de conteúdo acrescenta **Storage Blob Data Reader** no mesmo escopo que **Monitoring Reader**:

```bash
SCOPE="/subscriptions/$(az account show --query id --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Storage Blob Data Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

No Google Cloud, ele acrescenta os dois papéis:

```bash
PROJECT_ID=$(gcloud config get-value project)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/storage.objectViewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.dataViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

O comando de um nível mais baixo substitui a política da AWS pela do nível mais baixo. **Desativado** não acrescenta nada, então deixa no lugar o que um comando anterior concedeu até você excluí-lo: a política `OneUptimeDataSecurity` na AWS, com `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, e os papéis do nível de conteúdo no Azure e no Google Cloud. De qualquer forma, a Segurança de dados para de ler na hora: ela lê só o que o nível da conexão indica. [Configurar a Segurança de dados](/docs/data-security/setup) lista cada ação da política, e o que a Segurança de dados guarda do que lê.

## Verificações de casos de segurança

Na AWS, a mesma conexão pode permitir que um [caso de segurança](/docs/telemetry/security-cases#como-o-oneuptime-verifica-uma-etapa) verifique se o que um ataque mudou em um usuário ou uma função do IAM foi desfeito: a chave de acesso que ele criou, a senha de console que ele definiu, as políticas que ele anexou ou escreveu, os grupos aos quais ele adicionou o usuário, o dispositivo de MFA que ele ativou, o usuário ou a função que ele criou, e a política de confiança que ele definiu em uma função. Em **Mais campos**, **Verificações de casos de segurança** fica em **Desativado** até você ativar essa configuração, e o comando que o formulário mostra muda junto. Cada ação apenas lê, e nenhuma lê um segredo: o ID de uma chave de acesso e se ela está ativa, nunca a chave, e que uma senha de console está definida, nunca a senha. O documento de uma política em linha, que diz o que a política concede, só é lido para uma política que o ataque escreveu, para distinguir o documento dela de um que uma pessoa colocou de volta. Um documento que o ataque escreveu e que passa dos 1.000 caracteres que o OneUptime guarda de um evento do CloudTrail é lido de novo por inteiro no histórico de eventos do CloudTrail da conta, com a ação `cloudtrail:LookupEvents` que toda conexão tem para ler o que mudou.

| O que o caso lê de cada usuário e cada função citados nos eventos do CloudTrail dele | Ações |
| --- | --- |
| O usuário, ou que ele não existe mais | `iam:GetUser` |
| As chaves de acesso dele, e se cada uma está ativa | `iam:ListAccessKeys` |
| Se ele tem uma senha de console, e desde quando | `iam:GetLoginProfile` |
| As políticas gerenciadas dele, os nomes das políticas em linha dele, e o documento da que o ataque escreveu | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| Os grupos dos quais ele faz parte | `iam:ListGroupsForUser` |
| Os dispositivos de MFA dele | `iam:ListMFADevices` |
| A função, em quem a política de confiança dela confia, ou que ela não existe mais | `iam:GetRole` |
| As políticas gerenciadas da função, os nomes das políticas em linha dela, e o documento da que o ataque escreveu | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

O comando da função acrescenta uma política em linha própria, `OneUptimeSecurityCaseChecks`, com mais uma linha, e o StackSet de uma organização a coloca na função de cada conta:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

Com uma **Chave de acesso**, a política vai para um grupo com o mesmo nome, `OneUptimeSecurityCaseChecks`, ao qual o usuário é adicionado:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

Um caso só lê uma alteração de volta por meio de uma conexão que alcança a conta em que a alteração foi feita, e não pergunta nada ao IAM por meio de uma conexão com **Verificações de casos de segurança** em **Desativado**: ele nomeia essas alterações para você confirmar e diz para ativar essa configuração. **Desativado** não acrescenta nada, então deixa no lugar o que um comando anterior concedeu até você excluí-lo, com `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. Um comando executado antes de a configuração ler funções concede só as leituras de um usuário, e um executado antes de ela ler os documentos das políticas em linha não concede a leitura de nenhum documento: execute de novo o comando da conexão e, até fazer isso, um caso nomeia essas alterações para você confirmar e diz para executá-lo.

## O que o OneUptime lê

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Recursos | Cada recurso dos tipos que o OneUptime conhece, em cada região que você usa, pelo Cloud Control | Cada recurso das assinaturas, pelo Resource Graph | Cada recurso dos projetos, pelo Cloud Asset Inventory |
| Métricas | As principais métricas de cada serviço, como CPU, rede e verificações de status de uma instância | Até 20 métricas principais por recurso | As principais métricas de cada tipo de recurso |
| Alterações | Os eventos de gerenciamento do CloudTrail | Os eventos administrativos do log de atividades | O log de auditoria Admin Activity |
| Eventos de integridade | AWS Health | Service Health e Resource Health | Service Health |
| Custos | Os de cada dia, faturados, amortizados e líquidos, por serviço e região, e por recurso com Custos por recurso ativado, pelo Cost Explorer | Os de cada dia, reais e amortizados, por recurso e serviço, pelo Cost Management | Os de cada dia, com e sem os créditos, por serviço, região e recurso, pela sua exportação de faturamento para o BigQuery |
| Formas de gastar menos | Cost Optimization Hub | Azure Advisor | O Recommender |
| Compromissos | Savings Plans e instâncias reservadas: o que cobrem e quanto deles é usado, pelo Cost Explorer, e cada um com o fim, pelo Cost Explorer e pela API do Savings Plans | Planos de economia e reservas: o que cobrem, pelo Cost Management, e cada um com o fim, com Reservations Reader e Savings plan Reader | Descontos por compromisso de uso: o que cobrem, pela sua exportação de faturamento para o BigQuery, e cada compromisso do Compute Engine com o fim, pelo Cloud Asset Inventory |
| Leitura a cada | 10 minutos | 5 minutos | 5 minutos |
| Um recurso excluído | Arquivado assim que uma listagem completa não o tem mais | Arquivado assim que uma listagem completa não o tem mais | Arquivado assim que uma listagem completa não o tem mais |

Cada leitura continua de onde a anterior parou, então cada ponto de dados e cada alteração são gravados uma única vez. Com **Logs de auditoria da nuvem** ativado em Eventos de segurança, as mesmas leituras também guardam os logs de auditoria das contas como [eventos de segurança](/docs/telemetry/security-events#ler-os-logs-de-auditoria-das-suas-contas-de-nuvem). A primeira leitura de uma conexão nova começa em até um minuto e volta uma hora para as métricas e 2 horas para as alterações; depois de uma pausa, uma leitura volta no máximo 6 horas para a maioria das métricas e 24 horas para as alterações. Um recurso que só informa métricas, e que nenhuma listagem tem, é arquivado após 7 dias sem métricas. Quando o OneUptime não consegue ler uma conta, porque o segredo dela expirou ou uma função foi retirada, os recursos dela continuam, como **Não reportando**: só contam os dias em que a conta é lida. Quando você exclui uma conexão ou a desativa, os recursos dela são arquivados 7 dias depois. Os custos são lidos duas vezes por dia, e as formas de gastar menos e os compromissos uma vez por dia.

As chamadas que o OneUptime faz são cobradas da sua conta de nuvem, aos preços da sua nuvem. Listar recursos, ler alterações e eventos de integridade, ler as formas de gastar menos e ler os custos do Azure não custa nada; ler métricas, sim, e também ler os custos da AWS e do Google Cloud. O teste estima o custo do que encontra, e ler com menos frequência custa menos: altere **Frequência de leitura de métricas** em **Mais campos**.

| Nuvem | Preço |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $0.01 a cada 1.000 métricas, e cada métrica principal de um recurso é uma métrica por leitura |
| Custos da AWS | Cost Explorer: $0.01 por solicitação. Uma leitura dos custos faz duas ou algumas mais, os compromissos dez a dezesseis por dia e Custos por recurso mais algumas por dia |
| Azure | As primeiras 1.000.000 leituras de métricas por mês de cada assinatura são gratuitas, depois $0.01 a cada 1.000 |
| Google Cloud | As primeiras 1.000.000 séries temporais lidas por mês são gratuitas, depois $0.50 por milhão |
| Custos do Google Cloud | O BigQuery cobra a consulta da sua exportação de faturamento: o primeiro 1 TiB por mês é gratuito, depois $6.25 por TiB |

As métricas principais de um namespace do Service Bus ou do Event Hubs são lidas para cada uma de suas filas, tópicos e event hubs, divididas pela dimensão `EntityName`, na mesma única chamada por namespace e leitura: com uma leitura a cada 5 minutos, um namespace de 50 filas custa 12 chamadas por hora, o mesmo que um namespace de uma só fila. Uma leitura pega até 1.000 deles por namespace, e avisa quando há mais. As métricas de cada um aparecem na página dele em [Filas](/docs/telemetry/queues#azure-service-bus), atribuídas como o receptor `azure_monitor` do coletor as atribui, e quando esse receptor também lê uma métrica de uma fila, os valores dele são mantidos e os da conexão deixados de fora, então nada é contado duas vezes.

As `Requests` de um Container App são lidas uma vez por categoria de código de status, para que a página dele distinga as respostas 5xx, numa chamada própria que os Container Apps de uma assinatura e região compartilham: com uma leitura a cada 5 minutos, até 50 Container Apps custam 12 chamadas por hora a mais, o mesmo que um só.

As métricas do Azure Monitor são lidas como a Microsoft recomenda para quem lê muitos recursos. Os recursos de uma assinatura, região e tipo que são lidos com as mesmas métricas compartilham chamadas `metrics:getBatch` de até 50, cada chamada pede apenas agregações com as quais cada uma de suas métricas é fornecida, e no máximo 4 chamadas são executadas ao mesmo tempo em uma região de uma assinatura, menos enquanto o Azure disser que está ocupado. Uma chamada que o Azure limita é repetida após uma espera, ou tanto depois quanto o Azure pedir, e uma métrica para a qual o Azure estava ocupado demais é pedida de novo na mesma leitura e na seguinte. Uma métrica que o Azure diz não fornecer para um recurso não é pedida de novo por um dia. Um recurso que o Azure Monitor não consegue resolver também não é pedido de novo por um dia, e uma leitura nomeia todos esses recursos em um único aviso, enquanto os outros recursos do seu lote continuam sendo lidos, um de cada vez se o Azure recusou o lote. O Azure Monitor não guarda métricas da própria interface de rede de um ponto de extremidade privado, então elas nunca são pedidas para ela. Ler em lotes requer a função **Monitoring Reader** na própria assinatura, que o comando de configuração concede: onde o aplicativo a tem apenas em alguns recursos, eles são lidos um de cada vez, e a leitura avisa. Acima das métricas de um recurso, sua página diz quando foram lidas pela última vez, e **Mostrar o motivo** lista as que não puderam ser lidas, com o que o Azure respondeu.

Algumas métricas principais que o Azure Monitor guarda no máximo a cada cinco minutos, como a verificação de integridade de um app do App Service e o armazenamento de uma conta do Azure Cosmos DB, são lidas em uma chamada própria a cada 15 minutos, 3 pontos por chamada: com uma leitura a cada 5 minutos, um recurso assim custa 4 chamadas a mais por hora, e um recurso sem elas, nada a mais. A linha de cada uma na página do seu recurso diz que ela chega a cada 5 minutos; dê a um monitor de uma delas uma janela de 30 minutos ou mais. Entre as chamadas delas, um recurso mantém os últimos valores delas até que tenham 40 minutos, para que não apareçam e sumam da página nem da integridade dele, e o bloco de cada uma diz a idade do seu valor. Um app do App Service com verificação de integridade é avaliado por ela: **Degradado** assim que uma instância falha nela, e **Não íntegro** assim que menos da metade das instâncias dele passa nela. A página de uma conta do Azure Cosmos DB começa pelo tamanho dos dados, pelo tamanho do índice e pelos documentos dela. O Azure Monitor guarda algumas métricas principais por hora, como a capacidade usada de uma conta do Azure Storage: elas são lidas uma vez por hora, quando têm 2 horas, e mantidas até terem 4 horas. O uso do sistema de arquivos de um app do App Service, que o Azure Monitor guarda em períodos de seis horas, chega a cada 6 horas, de 12 a 18 horas depois do período que mede, e é mantido até ter 19 horas.

O uso de memória e de disco de uma VM do Compute Engine não são métricas do próprio Google Cloud: o [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) os informa de dentro da VM. O OneUptime os lê de cada VM em que ele é executado e avalia o quanto sua memória e seu disco mais cheio estão ocupados; a página de uma VM sem ele diz que ela precisa do agente e leva às instruções do Google para instalá-lo. Um projeto em que nenhuma VM o executa é consultado uma vez por hora, não a cada leitura. A uma VM que os informa são oferecidos mais três monitores recomendados, cada um sobre 15 minutos: a memória dela em 95% ou mais, e qualquer um dos discos dela em 90% ou mais e em 95% ou mais. O incidente de cada um traz o comando `gcloud compute ssh` que mostra o que enche a VM, para executar no Google Cloud Shell. A uma VM sem o agente não é oferecido nenhum dos três.

A aba **Métricas** de um recurso lista, em **Mais métricas**, as outras métricas que a nuvem publica para ele quando você escolhe **Listar métricas**, o que não custa nada. Com **Adicionar**, o OneUptime passa a ler uma delas com as métricas principais do recurso a partir da próxima leitura, para esse recurso ou para todos os recursos do tipo dele que a conexão lê, para que você possa mostrá-la em gráficos e usá-la em alertas como uma métrica principal; a caixa de diálogo diz antes o que isso acrescenta à fatura. Uma métrica com dimensões também pode ser adicionada dividida por uma delas, como `ApiName` do Azure ou `AvailabilityZone` de um balanceador de carga da AWS, com uma série para cada valor, até 10 por recurso. No Google Cloud, que cobra cada série temporal que uma leitura retorna, o OneUptime pede só os 10 valores mais ativos de cada recurso, e verifica a cada hora quais são. Uma VM que começa a informar uma métrica assim, quando o Ops Agent passa a rodar nela, é lida a partir da leitura seguinte. Numa métrica cujos valores o Google Cloud não consegue ordenar, os mais ativos são encontrados a cada hora entre todos os valores, que o Google Cloud cobra: o diálogo diz isso antes de ela ser adicionada e os conta no custo. **Remover** lista primeiro os monitores, widgets de painel, SLOs e regras de gravação que leem a métrica, cada um como um link, pois eles deixam de receber dados novos depois que ela é removida. Para uma métrica adicionada para todos os recursos do seu tipo, **Remover** pode, em vez disso, mantê-la só para os recursos que eles leem, para que os demais deixem de custar. São lidas no máximo 10 métricas adicionadas por recurso, e 50 por conexão, e os Proprietários do projeto e os Administradores do projeto podem adicioná-las e removê-las. Cada seção das métricas de um recurso também conta as métricas principais que ele não reportou no intervalo de tempo exibido: abra a contagem para ver desde quando e o motivo provável, como uma métrica que só uma réplica reporta ou uma leitura que a nuvem recusou, com o que resolve isso.

Duas métricas principais que as nuvens delas descontinuam não são mais lidas: `ServerSideLatency` de uma conta do Azure Cosmos DB, que `ServerSideLatencyDirect` e `ServerSideLatencyGateway` substituem, e `pubsub.googleapis.com/topic/send_message_operation_count` de um tópico do Pub/Sub, que `pubsub.googleapis.com/topic/message_sizes_count` substitui. Um monitor de Metrics que lia uma delas agora lê o que a substitui, e **Atividade recente** na **Visão geral** dele diz o que mudou: um monitor do Cosmos DB lê a latência que a conta dele informa, em modo direto ou de gateway, com os mesmos limites, e um monitor do Pub/Sub lê as mensagens publicadas por minuto onde lia operações de publicação por segundo, então cada limite comparado com ela é 60 vezes o que era. Revise os critérios de um monitor movido. Os gráficos de um painel e a métrica de um SLO são movidos da mesma forma. Um que não pôde ser movido, como um monitor do Pub/Sub que lê as publicações pelo código de resposta, continua com sua métrica lida para ele, e sua **Visão geral** diz o que ler no lugar; um de uma conta do Cosmos DB que não tinha informado nenhuma das duas latências é movido em até uma hora depois que a conta informa uma.

## O que você vê no OneUptime

- **A página de uma conta.** Em **Nuvem → Contas**, a visão geral de uma conta conta os recursos dela por tipo e região e diz quando uma conexão a leu pela última vez. Os **Recursos** dela os listam, as **Alterações** listam o que mudou nela, os mais recentes primeiro, e a **Topologia** desenha as regiões, as redes nelas e o que roda em cada uma, com os incidentes e alertas abertos nos recursos aos quais estão vinculados. Em **Alterações**, uma alteração feita pelo OneUptime AI mostra **OneUptime AI**, com o incidente ou alerta que ela corrigiu (a menos que seja privado), quem a aprovou ou que foi aplicada sozinha, e um link para a entrada dela nos **Atividade de IA** da conta. O **Feed** dela registra como a conta chegou ao OneUptime, quando o agente de IA de nuvem dela se conectou ou foi redefinido, e quem alterou o que o OneUptime AI pode fazer nela. Sua visão **Conexões** desenha a que cada recurso está conectado, ao redor dele: primeiro os recursos mais conectados da conta, depois o recurso que você escolher, sua pesquisa ou o que precisa de atenção, e um clique leva um recurso para o centro. **Abrir na Topologia** no cartão **Recursos conectados** de um recurso o abre ali.
- **As alterações de um recurso.** Uma alteração é guardada como um evento de alteração vinculado ao recurso que ela alterou e à conta dele, e desenhada como um marcador nos gráficos de métricas do recurso, junto com os incidentes e alertas dele. Gráficos filtrados para nenhum recurso deixam de fora o log de atividades de uma conta de nuvem, para que uma conta movimentada não esconda os seus deploys; os eventos de integridade do provedor continuam neles.
- **Incidentes e alertas.** Vincule um recurso de nuvem a um monitor, um incidente ou um alerta nos recursos vinculados dele, e os incidentes e alertas dele são listados na página do recurso. Um monitor de site, API, SSL, ping ou porta cujo host leva a um endpoint de um recurso, diretamente ou pelo DNS, lista o recurso em **Recursos de nuvem sugeridos** no cartão **Recursos Vinculados**: selecione **Vincular recurso** para vinculá-lo.
- **A integridade de um recurso.** Cada leitura guarda o valor mais recente das principais métricas de um recurso e as avalia: um recurso mostra **Íntegro**, **Degradado** ou **Não íntegro**, com o motivo, como verificações de status com falha ou armazenamento quase cheio, e **Não reportando** quando as métricas dele param. **Nuvem → Visão geral** e a visão geral de uma conta listam o que precisa de atenção, o mais urgente primeiro. A página de um recurso começa pelos números com que seu tipo é lido, como CPU, memória, rede e discos de uma máquina virtual, e um número que a última leitura não trouxe mostra **Não reportado**. Uma leitura grava a integridade de um recurso assim que ela muda, e os números da sua página quando um deles cai pela metade ou dobra, ou quando eles têm 20 minutos.
- **Monitores recomendados.** As **Recomendações** de uma conta listam os monitores que o OneUptime recomenda para os recursos dela, por tipo de recurso, com os recursos a que cada um se destina e quantos já o têm: adicione um a um recurso, ou a todos os recursos do tipo dele de uma vez, e o menu lateral conta os que ainda faltam configurar. A aba **Recomendações** de um recurso oferece os dele. Cada monitor lê as métricas principais que a conexão lê, a cada 5 minutos, sobre os últimos 30 minutos na AWS e os últimos 15 no Azure e no Google Cloud, e fica vinculado ao recurso. Uma conexão lida com menos frequência dá a cada monitor uma janela mais longa, o bastante para julgar cada valor que uma leitura traz: lida a cada hora, as últimas 2 horas. Um monitor criado antes de o intervalo mudar mantém a janela dele. Uma contagem, como erros ou requisições limitadas, é totalizada nessa janela, então uma conta que [transmite as métricas](/docs/telemetry/cloud-streaming) e uma que é lida alertam igual, a transmitida mais cedo. Os dias que faltam para um certificado expirar, que o ACM publica duas vezes por dia, são lidos uma vez por hora: o monitor dele lê os últimos 2 dias e alerta quando restam 30 dias ou menos ao certificado, ou quando o ACM deixa de publicá-los porque ele expirou. As conexões de uma instância do RDS são medidas em relação a 90% do limite de conexões da classe e do mecanismo dela. Enquanto um [evento de manutenção](/docs/scheduled-maintenance/creating-events) contém um recurso, os monitores dele não abrem incidentes nem alertas. A um app do App Service com verificação de integridade são oferecidos mais dois, sobre os últimos 30 minutos, porque o Azure Monitor guarda sua métrica a cada cinco minutos: um para uma instância que falha nela e outro para menos da metade de suas instâncias passando nela, e cada incidente dá o comando para o Azure Cloud Shell que nomeia a instância que falha.
- **Quanto as contas custam.** **Nuvem → Gastos → Custos** desenha os gastos de cada dia e para onde vão, **Nuvem → Gastos → Economias** lista as formas de gastar menos, **Nuvem → Gastos → Orçamentos** avisa você antes que um mês, um trimestre ou um ano custe mais do que deveria, e **Nuvem → Gastos → Previsão** diz quanto os próximos meses estão a caminho de custar: [Custos e economias da nuvem](/docs/telemetry/cloud-costs).

## Ações de economia

A mesma conexão pode deixar o OneUptime aplicar as economias que encontra: as que um proprietário aprova, as que uma regra de IA para economias faz e as paradas de um agendamento fora do horário ([Custos e economias na nuvem](/docs/telemetry/cloud-costs#aplicar-economias)). Em **Mais campos**, **Ações de economia** fica em **Desativado** até você escolher outra coisa, e o comando que o formulário mostra muda de acordo:

| Ações de economia | O que o OneUptime pode alterar | O que o comando adiciona |
| --- | --- | --- |
| **Desativado** | Nada: a conexão só lê. | Nada |
| **Parar, iniciar e limpar** | Parar e iniciar instâncias e bancos de dados, mudar um volume gp2 para gp3, excluir um disco não anexado após um instantâneo final e recriá-lo a partir dele, excluir um instantâneo antigo ou uma imagem sem uso, e liberar um endereço sem uso | AWS: a política em linha `OneUptimeSavingsActions` na função ou no usuário. Azure: a função personalizada **OneUptime Savings Actions** em cada assinatura. Google Cloud: o papel personalizado `oneuptimeSavingsActions` em cada projeto, e a API do Compute Engine ativada |
| **Parar, iniciar, limpar e redimensionar** | Tudo isso, e redimensionar uma instância ou um banco de dados para o tamanho recomendado, o que a reinicia | O mesmo, com o redimensionamento |

A política e as funções permitem estas ações, e nada mais:

| Nuvem | Parar, iniciar e limpar | Redimensionar |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

Na AWS, `ec2:CreateTags` só é permitido enquanto um instantâneo ou um volume é criado, para marcar o que o OneUptime criou com a alteração a que serve. Nada muda sozinho: cada alteração aguarda a aprovação de um proprietário, uma regra de IA para economias ou um agendamento. Para retirar o acesso, defina **Ações de economia** como **Desativado** e exclua a política ou a função; uma alteração solicitada depois falha, diz por quê e não muda nada.

## Permitir que a IA corrija problemas

O OneUptime AI lê toda conta conectada enquanto investiga, com o acesso somente leitura descrito acima. Para que ele também corrija problemas, como reiniciar um serviço, aumentar a escala dele ou revertê-lo, abra a conta em **Nuvem → Contas** e selecione **Permitir que a IA corrija problemas** no cartão **Agente de IA** da **Visão geral** dela.

A caixa de diálogo faz uma única pergunta, **Até onde a IA pode ir?**: **Perguntar antes**, o padrão, em que o OneUptime AI propõe cada correção e uma pessoa a aprova com um clique, ou **Corrigir problemas seguros por conta própria**, em que as alterações seguras são executadas sozinhas e as mais arriscadas continuam aguardando aprovação. Todo o resto tem um padrão seguro em **Mais campos**. Depois ela mostra um comando, escrito para esta conta: execute-o no AWS CloudShell, no Azure Cloud Shell ou no Google Cloud Shell, conectado como alguém que pode criar funções na conta. O comando cria uma função que só pode fazer as alterações ativadas e inicia com ela o agente de IA de nuvem na sua conta. O agente se conecta sozinho em poucos minutos, e a caixa de diálogo avisa: não há nada para colar de volta.

O comando contém uma chave criada só para o agente desta conta, que vale por um dia até o agente se conectar com ela: abra a caixa de diálogo de novo para obter uma nova. Só quem pode redefinir o agente e editar a conta recebe uma.

Em uma conta da AWS encontrada por uma conexão que lê uma AWS Organization, a caixa de diálogo também pergunta **Quais contas?**: **Todas as contas da organização** configura um agente em cada uma de suas contas com um único comando no AWS CloudShell da conta de gerenciamento, cada agente com a própria chave e a mesma função de privilégio mínimo, e mostra quais agentes se conectaram.

O agente roda o mês inteiro na sua conta, cobrado pela sua nuvem aos preços de tabela dela. No Google Cloud, ele roda em uma pequena VM própria, em uma rede que não deixa nada entrar; para um projeto cuja organização não permite endereço IP externo em nenhuma VM, escolha **Cloud Run** em **Onde o agente é executado**, em **Mais campos**:

| Nuvem | O que roda | Cerca de |
| --- | --- | --- |
| AWS | Uma tarefa do ECS Fargate de 0.25 vCPU e 0.5 GB, e o endereço IPv4 público dela, aos preços de `us-east-1` | $13 por mês |
| Azure | Uma réplica do Container Apps de 0.25 vCPU e 0.5 GiB, depois da cota gratuita mensal da assinatura, de 180.000 vCPU-segundos e 360.000 GiB-segundos | $14 por mês |
| Google Cloud | Uma VM `e2-micro` do Compute Engine, com o disco de inicialização padrão de 10 GB e o endereço IPv4 externo dela, aos preços de `us-central1`. O nível gratuito do Google Cloud cobre uma VM `e2-micro` por mês em `us-central1`, `us-west1` e `us-east1` | $10 por mês |
| Google Cloud, no Cloud Run | Uma instância do Cloud Run de 1 vCPU e 0.5 GiB com CPU sempre alocada, que ocupa uma vCPU inteira, depois do nível gratuito mensal de 240.000 vCPU-segundos e 450.000 GiB-segundos | $45 por mês |

O que o agente pode alterar, como cada alteração é classificada em níveis e desfeita, e como ler os registros dele: [Agentes de IA para a infraestrutura](/docs/ai/infrastructure-ai-agents#em-uma-conta-de-nuvem).

## Solução de problemas

:::details O teste diz que a chave ou o segredo não foi aceito
Copie tudo o que o comando exibiu e cole de novo. Uma chave criada há um minuto pode levar um minuto para funcionar. Um segredo do Azure expirado também é recusado: execute o comando de novo.
:::

:::details O teste faz login, mas não consegue ler
Execute o comando de novo: ele concede os papéis de que o OneUptime precisa. Na AWS, execute o comando que o formulário mostra para este projeto: uma função criada para outro projeto confia no ID externo daquele projeto, não no deste.
:::

:::details A função deixa o OneUptime fazer login sem o ID externo do seu projeto
A política de confiança dela não exige o ID externo do seu projeto com a condição `sts:ExternalId`, então qualquer projeto que conheça o ARN da função poderia ler a sua conta por meio do OneUptime, e o OneUptime não usa a função. Adicione a condição que a mensagem mostra à declaração que confia no OneUptime, ou execute o comando de novo e conecte a função que ele exibe. Um teste verifica a função de novo na hora e, assim que ela passa, as leituras usam a função imediatamente; sem um teste, elas a verificam de novo em até uma hora.
:::

:::details O Google Cloud não deixa o comando criar uma chave
Uma política da organização, `iam.disableServiceAccountKeyCreation`, pode proibir chaves de conta de serviço. Peça ao administrador da sua organização uma exceção para o projeto, ou [envie as métricas com o seu próprio coletor](/docs/telemetry/cloud-resources).
:::

:::details Nenhum recurso aparece
A primeira leitura lista cada recurso da conta, informe ele métricas ou não. Se uma conexão não estiver funcionando, **Ver erro** em **Nuvem → Conectar** diz por que a última leitura dela falhou.
:::

:::details Faltam algumas contas da organização
Uma conexão lê até 50 contas, assinaturas ou projetos, e cada leitura avisa quando há mais. Conecte as outras com uma conexão própria.
:::

:::details Uma leitura tem avisos
Uma leitura que funciona ainda pode deixar algo de fora, como uma métrica que a nuvem não retornou para alguns recursos, ou as filas de um namespace além das primeiras 1.000. Em **Nuvem → Conectar**, o status da conexão diz então quantos avisos a última leitura dela teve: selecione-os para ler cada um. Um aviso de que o Azure Monitor não conseguiu resolver alguns recursos os nomeia, com o que o Azure respondeu: o Azure Monitor não tem métricas deles, então eles só são pedidos de novo um dia depois, enquanto os outros são lidos normalmente.
:::

## Próximos passos

:::cards
- [Recursos de nuvem](/docs/telemetry/cloud-resources): Rode o seu próprio OpenTelemetry Collector, ou transmita as métricas do CloudWatch.
- [Deploys e alterações](/docs/telemetry/change-events): Cada alteração que o OneUptime registra, e como o OneUptime AI as lê.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Crie alertas sobre as métricas de um recurso.
:::
