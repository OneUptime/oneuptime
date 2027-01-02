# Conectar una cuenta en la nube

Conecta una cuenta de AWS, una suscripción de Azure o un proyecto de Google Cloud desde el panel, y OneUptime enumera cada recurso que contiene, lee sus métricas clave y dice cómo está cada uno, registra lo que cambió en ellos y lo que tu proveedor de nube dice sobre su estado, y lee cuánto cuesta la cuenta y cómo podría costar menos. Ejecutas un comando en el terminal del navegador de tu nube y pegas lo que imprime: no hay ningún recopilador que ejecutar ni nada que instalar.

:::cards
- [Amazon Web Services](#amazon-web-services): Un rol de IAM con el que OneUptime inicia sesión, o una clave de acceso.
- [Microsoft Azure](#microsoft-azure): Una aplicación con los roles Monitoring Reader y Cost Management Reader.
- [Google Cloud](#google-cloud): Una cuenta de servicio con seis roles de solo lectura.
- [Qué lee OneUptime](#qué-lee-oneuptime): Recursos, métricas, cambios, eventos de estado y costos, con qué frecuencia y cuánto cuesta leerlos.
- [Costos y ahorros en la nube](/docs/telemetry/cloud-costs): Cuánto cuesta cada cuenta, las formas de gastar menos y presupuestos que alertan.
- [Transmitir métricas y registros de CloudWatch](/docs/telemetry/cloud-streaming): Cada métrica en minutos, y CloudWatch Logs, a través de Amazon Data Firehose.
- [Transmitir métricas y registros de Azure Monitor](/docs/telemetry/cloud-streaming-azure): Las métricas clave en minutos, y los registros de recursos, leídos de centros de eventos de tu suscripción.
- [Transmitir registros de Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): Cada registro en cuanto se escribe, enviado a través de Pub/Sub.
- [Seguridad de datos](#seguridad-de-datos): Lo que la conexión permite leer a Seguridad de datos, y lo que añade cada nivel al comando.
- [Acciones de ahorro](#acciones-de-ahorro): El acceso limitado con el que OneUptime aplica los ahorros que apruebas.
- [Permitir que la IA corrija problemas](#permitir-que-la-ia-corrija-problemas): Un comando más, y OneUptime AI puede corregir lo que encuentra.
:::

## Cómo funciona

```mermaid title="De tu nube a los recursos en la nube"
flowchart TB
    cmd["Un comando en el<br/>terminal de tu nube"] --> access["Acceso de solo lectura"]
    access --> ou["OneUptime lo lee<br/>cada pocos minutos"]
    ou --> res["Recursos en la nube"]
    ou --> met["Métricas"]
    ou --> chg["Cambios y<br/>eventos de estado"]
```

- **El acceso solo puede leer.** El comando crea un acceso que lee tus recursos y su configuración, sus métricas, lo que cambió, los eventos de estado de tu proveedor y lo que cuesta la cuenta, y nada más: las acciones que se enumeran abajo en AWS, los roles **Monitoring Reader** y **Cost Management Reader** en Azure, con **Reservations Reader** y **Savings plan Reader** cuando un administrador global los concede, y seis roles de lector en Google Cloud. OneUptime nunca lee datos ni secretos con él, salvo líneas de log cuando permites que la IA lea los logs de una cuenta, y muestras de contenido cuando las activas para [Seguridad de datos](#seguridad-de-datos). Elimínalo para cortar el acceso de OneUptime.
- **OneUptime lee según una programación.** Cada 5 minutos para Azure y Google Cloud, y cada 10 minutos para AWS, salvo que elijas otro intervalo al conectar. Cada lectura registra también lo que cambió desde la anterior, y cada 30 minutos una lectura vuelve a enumerar cada recurso.
- **Los registros requieren un paso más.** Ninguna nube permite leer sus registros como se leen sus métricas: llegan a través de un flujo que usted configura en la nube y que su nube factura. Una vez conectada una cuenta, OneUptime indica lo que recopila y ofrece **Configurar los registros**, y en **Nube → Conectar** la línea **Registros** de cada conexión indica si llegan sus registros, con **Configurar los registros** al lado mientras no lleguen.
- **Cada recurso tiene su propia página.** Los recursos aparecen en **Nube → Todos los recursos** con su estado, sus métricas clave, propietarios y etiquetas. La página de un recurso enumerado muestra también sus **Recursos conectados** (dónde se ejecuta, qué le envía tráfico), sus endpoints, etiquetas y ajustes, y sus **Incidentes**, **Alertas** y **Cambios**. Busca en la lista una dirección IP o un nombre de host, o parte de ellos, para ver qué recurso responde en ellos.
- **Cada cuenta tiene su propia página.** Las cuentas aparecen en **Nube → Cuentas** con sus recursos por tipo y región, sus **Costos**, sus **Cambios** y una **Topología** de cómo encajan sus recursos.
- **Nube se abre en su vista general.** **Nube → Vista general** enumera los recursos que necesitan atención y por qué, lo que cuestan las cuentas este mes y lo que tus nubes dicen que se podría ahorrar. [Costos y ahorros en la nube](/docs/telemetry/cloud-costs) explica cómo se leen los costos, los ahorros y los presupuestos. Cuando tus cuentas ejecutan aplicaciones en plataformas de aplicaciones gestionadas, la tarjeta **Plataformas de aplicaciones** cuenta sus entornos y aplicaciones, y cada recuento abre esa lista en Plataformas de aplicaciones, ya filtrada por esas cuentas.
- **OneUptime AI lee lo que cambió.** Una investigación de un incidente o una alerta vinculados a un recurso en la nube lee primero los cambios de ese recurso, y vuelve a leer el registro de actividad de la cuenta al empezar.

## Antes de empezar

- **Un Propietario del proyecto, un Administrador del proyecto o un Administrador de la nube.** Solo ellos pueden conectar, probar y editar cuentas en la nube.
- **El terminal de tu nube** (AWS CloudShell, Azure Cloud Shell o Google Cloud Shell), con una sesión iniciada por alguien que pueda crear un rol o usuario de IAM, un registro de aplicación o una cuenta de servicio.

## Amazon Web Services

:::steps
### Abrir el formulario de AWS

Ve a **Nube → Conectar** y elige **Amazon Web Services**.

### Ejecutar el comando en AWS CloudShell

Elige cómo inicia sesión OneUptime. Un **Rol de IAM** es la forma recomendada: no se guarda nada secreto y puedes eliminar el rol en cualquier momento. El formulario muestra el comando escrito para tu proyecto: crea un rol que confía en la cuenta de AWS de OneUptime con el ID externo de tu proyecto, e imprime el ARN del rol.

En **Qué leer**, elige esta cuenta o todas las cuentas de tu AWS Organization. Ejecuta el comando de la organización en su cuenta de administración: añade un StackSet que coloca el mismo rol en cada cuenta, ahora y a medida que se unen cuentas, y permite al rol de la cuenta de administración enumerar las cuentas. Una conexión lee hasta 50 cuentas.

Usa una **Clave de acceso** cuando no sea posible un rol: solo lee su propia cuenta. Este comando crea un usuario con los mismos permisos e imprime su clave:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Pegar lo que imprimió el comando de AWS

Pega todo lo que imprimió el comando en **Lo que imprimió el comando**. OneUptime extrae el ARN del rol, o el ID de la clave de acceso y su secreto.

### Probar y conectar AWS

OneUptime prueba la conexión al abrirse este paso: inicia sesión, cuenta los recursos que encuentra y dice cuánto cuesta leerlos. Selecciona **Conectar** para guardar.
:::

El rol y el usuario pueden hacer esto, y nada más:

| Para qué los usa OneUptime | Acciones |
| --- | --- |
| Encontrar los recursos que informan métricas, y leer sus métricas | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Nombrar cada recurso y leer sus etiquetas | `tag:GetResources`, `iam:ListAccountAliases` |
| Enumerar cada recurso y su configuración, a través de Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Leer lo que cambió: los eventos de administración de la cuenta | `cloudtrail:LookupEvents` |
| Leer los propios eventos de estado de AWS para la cuenta | `health:DescribeEvent*` |
| Leer lo que cuesta la cuenta, desde Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| Leer las formas de gastar menos, desde Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| Leer el estado actual y los eventos recientes de un recurso durante una investigación | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| Leer las cuotas de la cuenta durante una investigación | `servicequotas:ListServiceQuotas` |
| Leer líneas de log, solo cuando permites que la IA lea los logs de una cuenta | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| Enumerar las cuentas de la organización, desde su cuenta de administración | `organizations:ListAccounts` |

`apigateway:GET` solo se permite sobre las definiciones de las propias API, nunca sobre sus claves, y solo el rol de la cuenta de administración puede enumerar las cuentas de la organización. Las lecturas de Cost Explorer se permiten como tres familias de acciones `Get`, de costos, Savings Plans y reservas, que no cambian nada: ni el rol ni el usuario pueden comprar, renovar ni devolver un compromiso. AWS Health solo responde a cuentas con un plan de soporte Business, Enterprise On-Ramp o Enterprise: sin uno, OneUptime vuelve a preguntar un día después.

En cada región, OneUptime lista las instancias y los volúmenes de EC2, las VPC, las subredes y los grupos de seguridad, las puertas de enlace NAT, los grupos de Auto Scaling, los balanceadores de carga (Application, Network, Gateway y Classic), los clústeres de EKS, los clústeres y servicios de ECS, las funciones de Lambda, las bases de datos de RDS, ElastiCache, las colas de SQS, los temas de SNS, las tablas de DynamoDB, los flujos de Kinesis, las máquinas de estado de Step Functions, las API de API Gateway, los sistemas de archivos de EFS, los dominios de OpenSearch, los servicios de App Runner, los entornos de Elastic Beanstalk, las ACL web de WAF, los firewalls de Network Firewall, los grupos de usuarios de Cognito, las API GraphQL de AppSync y los endpoints de SageMaker, con sus etiquetas, las distribuciones de CloudFront y sus ACL web una sola vez, en us-east-1, y los aceleradores de Global Accelerator una sola vez, en us-west-2. También registra cómo se conectan: la subred y la VPC en las que se ejecuta cada recurso y los grupos de seguridad que lo protegen, adónde envía el tráfico cada balanceador de carga, y la red y las instancias de nodo de cada clúster de EKS. Un rol creado antes de que OneUptime listara un tipo se sigue leyendo sin él y sin ninguna advertencia: ejecuta el comando de nuevo para listar también ese tipo, como las subredes, los grupos de seguridad y los clústeres de EKS, o las ACL web, los firewalls, los aceleradores, los grupos de usuarios, las API GraphQL y los endpoints, que entonces se listan incluso antes de informar de una métrica.

OneUptime inicia sesión en un rol solo cuando su política de confianza exige el ID externo de tu proyecto, con la condición `sts:ExternalId` que escribe el comando. Antes de leer nada a través de un rol, y de nuevo cada día, OneUptime inicia sesión una vez con un ID externo que ningún proyecto tiene: que AWS rechace ese inicio de sesión es la prueba superada, así que el CloudTrail del rol muestra un `AccessDenied` de OneUptime aproximadamente una vez al día, sean cuantos sean los servidores de OneUptime que lo leen. Un rol que deja pasar ese inicio de sesión dejaría que cualquier proyecto que conozca su ARN leyera tu cuenta a través de OneUptime, así que OneUptime lo rechaza, no lee nada a través de él y dice qué condición añadir.

> [!NOTE]
> En un OneUptime autoalojado, la vía del **Rol de IAM** necesita una identidad de AWS propia de OneUptime que pueda llamar a `sts:AssumeRole`: el rol de IAM con el que se ejecuta el servidor (el rol de sus pods en Amazon EKS, definido en `serviceAccount.annotations` del chart de Helm, su rol de tarea en Amazon ECS o su perfil de instancia en Amazon EC2), o la clave de un usuario de IAM en `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` y `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, que se usa siempre que esté definida. Sin ninguna de las dos, el formulario ofrece una **Clave de acceso**.

## Microsoft Azure

:::steps
### Abrir el formulario de Azure

Ve a **Nube → Conectar** y elige **Microsoft Azure**.

### Ejecutar el comando en Azure Cloud Shell

El comando crea una aplicación con los roles **Monitoring Reader** y **Cost Management Reader** en tu suscripción actual, intenta darle **Reservations Reader** y **Savings plan Reader** en el inquilino, para listar sus reservas y planes de ahorro, que solo un administrador global con acceso elevado puede conceder (para cualquier otra persona dice que no se concedieron y continúa), e imprime los datos de la aplicación con la fecha en que vence su secreto:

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

En **Qué leer**, elige en su lugar todas las suscripciones del inquilino, y el rol se asigna al grupo de administración raíz del inquilino:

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

### Pegar lo que imprimió el comando de Azure

Pega todo lo que imprimió el comando en **Lo que imprimió el comando**. OneUptime extrae el `tenant`, el `appId`, el `password` y la fecha en que vence.

### Probar y conectar Azure

OneUptime prueba la conexión al abrirse este paso. Selecciona **Conectar** para guardar.
:::

Para leer más suscripciones con la misma aplicación, dale ambos roles en cada una:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime lee cada suscripción que la aplicación puede leer, hasta 50, salvo que enumeres algunas en **Suscripciones**. El secreto de la aplicación deja de funcionar en la fecha en que vence: desde 30 días antes, cada lectura avisa de ello. Ejecuta de nuevo el comando y pega lo que imprime para darle uno nuevo. Una credencial guardada solo se envía a la dirección para la que se introdujo: al cambiar el inquilino o su nube, se vuelve a pedir.

En cada suscripción, OneUptime lista los recursos de cada tipo cuyas métricas lee, con sus etiquetas, regiones y grupos de recursos, y también las subredes de cada red virtual y cada grupo de seguridad de red, con sus reglas. También registra cómo se conectan: la subred y la red virtual en las que se ejecuta cada máquina virtual, interfaz de red y conjunto de escalado, y los grupos de seguridad de red que la protegen, en sus interfaces y en su subred, adónde envía el tráfico cada balanceador de carga y cada puerta de enlace de aplicaciones, y la red y los conjuntos de escalado de nodos de cada clúster de AKS. **Monitoring Reader** lo lee todo, así que no hay nada más que conceder.

## Google Cloud

:::steps
### Abrir el formulario de Google Cloud

Ve a **Nube → Conectar** y elige **Google Cloud**.

### Ejecutar el comando en Google Cloud Shell

Ejecútalo en el proyecto que quieres supervisar. Activa las API que lee OneUptime, crea una cuenta de servicio con los roles **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** y **Compute Recommender Viewer**, e imprime su clave:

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

En **Qué leer**, elige en su lugar todos los proyectos de la organización, y los roles se asignan a la organización del proyecto:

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

### Pegar la clave

Pega todo lo que imprimió el comando. OneUptime lee el propio proyecto de la clave y guarda la clave cifrada.

### Probar y conectar Google Cloud

OneUptime prueba la conexión al abrirse este paso. Selecciona **Conectar** para guardar.
:::

Para leer más proyectos con la misma cuenta de servicio, dale estos roles en cada uno y enuméralos en **Proyectos**:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

La conexión de una organización lee hasta 50 de sus proyectos, salvo que enumeres algunos en **Proyectos**.

En cada proyecto, OneUptime enumera las instancias de Compute Engine, las redes de VPC, las subredes y las reglas de firewall, los balanceadores de carga con sus reglas de reenvío y servicios de backend, los buckets de Cloud Storage, los clústeres de GKE, las instancias de Cloud SQL, Memorystore y Spanner, los servicios de Cloud Run, Cloud Functions y los temas y suscripciones de Pub/Sub, con sus etiquetas, regiones y zonas. También registra cómo se conectan: la subred y la red en las que se ejecuta una instancia y las reglas de firewall que se le aplican, a dónde envía tráfico cada balanceador de carga, y la red y las VM de nodo de cada clúster de GKE. Un proyecto con la API de Cloud Asset desactivada se conecta igualmente, con una advertencia que da el comando para activarla: `gcloud services enable cloudasset.googleapis.com`.

Google Cloud no tiene ninguna API para los costos de un proyecto: OneUptime los lee de la exportación de tu cuenta de facturación a BigQuery, en cuanto indicas su tabla en **Tabla de la exportación de facturación**. [Costos y ahorros en la nube](/docs/telemetry/cloud-costs#google-cloud) muestra cómo.

## Seguridad de datos

La misma conexión puede permitir que [Seguridad de datos](/docs/data-security/index) lea los almacenes de datos de la cuenta: sus buckets, bases de datos y data warehouses. En **Más campos**, **Seguridad de datos** está en **Desactivado** hasta que elijas otra opción, y el comando que muestra el formulario cambia con ella:

| Seguridad de datos | Qué puede leer Seguridad de datos | Qué añade el comando |
| --- | --- | --- |
| **Desactivado** | Ninguno de los almacenes de la cuenta | Nada |
| **Solo configuración** | Quién puede acceder a cada almacén, y cómo son su cifrado, sus copias de seguridad y su registro de actividad. Nunca datos. | En AWS, una segunda política insertada, `OneUptimeDataSecurity`, de acciones de lectura. En Azure y Google Cloud, nada: **Monitoring Reader** y **Cloud Asset Viewer** ya la leen. |
| **Configuración y muestras de contenido** | Eso, y muestras de objetos y filas, para encontrar datos sensibles en ellos | En AWS, la misma política con `s3:ListBucket`, `s3:GetObject` y `kms:Decrypt` solo a través de S3. En Azure, **Storage Blob Data Reader**. En Google Cloud, `roles/storage.objectViewer` y `roles/bigquery.dataViewer`. |

En AWS, el comando del rol añade la política con una línea más. En el nivel de contenido, es:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM limita las políticas insertadas propias de un usuario a 2.048 caracteres en total, así que con una **Clave de acceso** la política va en un grupo, `OneUptimeDataSecurity`, al que se une el usuario:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

En Azure, el nivel de contenido añade **Storage Blob Data Reader** en el mismo ámbito que **Monitoring Reader**:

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

En Google Cloud, añade los dos roles:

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

Un comando de un nivel inferior sustituye la política de AWS por la de ese nivel. **Desactivado** no añade nada, así que deja en su sitio lo que concedió un comando anterior hasta que lo elimines: la política `OneUptimeDataSecurity` en AWS, con `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, y los roles del nivel de contenido en Azure y Google Cloud. En cualquier caso, Seguridad de datos deja de leer al momento: solo lee lo que indica el nivel de la conexión. [Configurar Seguridad de datos](/docs/data-security/setup) enumera cada acción de la política, y lo que Seguridad de datos conserva de lo que lee.

## Comprobaciones de casos de seguridad

En AWS, la misma conexión puede permitir que un [caso de seguridad](/docs/telemetry/security-cases#cómo-comprueba-oneuptime-un-paso) compruebe que se deshizo lo que un ataque cambió en un usuario o un rol de IAM: la clave de acceso que creó, la contraseña de consola que estableció, las políticas que adjuntó o escribió, los grupos a los que añadió al usuario, el dispositivo MFA que activó, el usuario o el rol que creó, y la política de confianza que estableció en un rol. En **Más campos**, **Comprobaciones de casos de seguridad** está en **Desactivado** hasta que lo actives, y el comando que muestra el formulario cambia con él. Cada acción solo lee, y ninguna lee un secreto: el ID de una clave de acceso y si está activa, nunca la clave, y que hay una contraseña de consola, nunca la contraseña. El documento de una política insertada, que dice lo que concede la política, solo se lee para una política que escribió el ataque, para distinguir su documento de uno que una persona volvió a poner. Un documento que escribió el ataque y que es más largo que los 1.000 caracteres que OneUptime guarda de un evento de CloudTrail se vuelve a leer entero del historial de eventos de CloudTrail de la cuenta, con la acción `cloudtrail:LookupEvents` que toda conexión tiene para leer lo que cambió.

| Lo que el caso lee de cada usuario y cada rol que nombran sus eventos de CloudTrail | Acciones |
| --- | --- |
| El usuario, o que ya no existe | `iam:GetUser` |
| Sus claves de acceso, y si cada una está activa | `iam:ListAccessKeys` |
| Si tiene contraseña de consola, y desde cuándo | `iam:GetLoginProfile` |
| Sus políticas administradas, los nombres de sus políticas insertadas, y el documento de la que escribió el ataque | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| Los grupos a los que pertenece | `iam:ListGroupsForUser` |
| Sus dispositivos MFA | `iam:ListMFADevices` |
| El rol, en quién confía su política de confianza, o que ya no existe | `iam:GetRole` |
| Las políticas administradas del rol, los nombres de sus políticas insertadas, y el documento de la que escribió el ataque | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

El comando del rol añade una política insertada propia, `OneUptimeSecurityCaseChecks`, con una línea más, y el StackSet de una organización la coloca en el rol de cada cuenta:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

Con una **Clave de acceso**, la política va en un grupo del mismo nombre, `OneUptimeSecurityCaseChecks`, al que se une el usuario:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

Un caso solo vuelve a leer un cambio a través de una conexión que llega a la cuenta en la que se hizo, y no pregunta nada a IAM a través de una conexión con **Comprobaciones de casos de seguridad** en **Desactivado**: nombra esos cambios para que los confirmes, y dice que lo actives. **Desactivado** no añade nada, así que deja en su sitio lo que concedió un comando anterior hasta que lo elimines, con `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. Un comando ejecutado antes de que la opción leyera roles solo concede las lecturas de un usuario, y uno ejecutado antes de que leyera los documentos de las políticas insertadas no concede la lectura de ningún documento: vuelve a ejecutar el comando de la conexión y, hasta que lo hagas, un caso nombra esos cambios para que los confirmes y dice que lo ejecutes.

## Qué lee OneUptime

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Recursos | Cada recurso de los tipos que conoce OneUptime, en cada región que usas, desde Cloud Control | Cada recurso de las suscripciones, desde Resource Graph | Cada recurso de los proyectos, desde Cloud Asset Inventory |
| Métricas | Las métricas clave de cada servicio, como la CPU, la red y las comprobaciones de estado de una instancia | Hasta 20 métricas clave por recurso | Las métricas clave de cada tipo de recurso |
| Cambios | Los eventos de administración de CloudTrail | Los eventos administrativos del registro de actividad | El registro de auditoría Admin Activity |
| Eventos de estado | AWS Health | Service Health y Resource Health | Service Health |
| Costos | Los de cada día, facturados, amortizados y netos, por servicio y región, y por recurso con Costos por recurso activado, desde Cost Explorer | Los de cada día, reales y amortizados, por recurso y servicio, desde Cost Management | Los de cada día, con y sin sus créditos, por servicio, región y recurso, desde tu exportación de facturación a BigQuery |
| Formas de gastar menos | Cost Optimization Hub | Azure Advisor | El Recommender |
| Compromisos | Savings Plans e instancias reservadas: lo que cubren y cuánto de ellos se usa, desde Cost Explorer, y cada uno con su fin, desde Cost Explorer y la API de Savings Plans | Planes de ahorro y reservas: lo que cubren, desde Cost Management, y cada uno con su fin, con Reservations Reader y Savings plan Reader | Descuentos por compromiso de uso: lo que cubren, desde tu exportación de facturación a BigQuery, y cada compromiso de Compute Engine con su fin, desde Cloud Asset Inventory |
| Se lee cada | 10 minutos | 5 minutos | 5 minutos |
| Un recurso eliminado | Se archiva cuando una enumeración completa ya no lo incluye | Se archiva cuando una enumeración completa ya no lo incluye | Se archiva cuando una enumeración completa ya no lo incluye |

Cada lectura retoma donde se detuvo la anterior, así que cada punto de datos y cada cambio se escribe una sola vez. Con **Registros de auditoría de la nube** activado en Eventos de seguridad, las mismas lecturas guardan también los registros de auditoría de las cuentas como [eventos de seguridad](/docs/telemetry/security-events#leer-los-registros-de-auditoría-de-sus-cuentas-en-la-nube). La primera lectura de una conexión nueva empieza en menos de un minuto y retrocede una hora para las métricas y 2 horas para los cambios; tras una pausa, una lectura retrocede como máximo 6 horas para la mayoría de las métricas y 24 horas para los cambios. Un recurso que solo informa métricas, y que ninguna enumeración incluye, se archiva tras 7 días sin métricas. Cuando OneUptime no puede leer una cuenta, porque su secreto caducó o porque se retiró un rol, sus recursos se quedan, como **Sin informar**: solo cuentan los días en los que se lee la cuenta. Cuando eliminas una conexión o la desactivas, sus recursos se archivan 7 días después. Los costos se leen dos veces al día, y las formas de gastar menos y los compromisos una vez al día.

Las llamadas que hace OneUptime se facturan a tu cuenta en la nube, a los precios de tu nube. Enumerar recursos, leer cambios y eventos de estado, leer las formas de gastar menos y leer los costos de Azure no cuesta nada; leer métricas sí, y también leer los costos de AWS y de Google Cloud. La prueba estima el coste de lo que encuentra, y leer con menos frecuencia cuesta menos: cambia **Frecuencia de lectura de métricas** en **Más campos**.

| Nube | Precio |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $0.01 por cada 1,000 métricas, y cada métrica clave de un recurso es una métrica por lectura |
| Costos de AWS | Cost Explorer: $0.01 por solicitud. Una lectura de los costos hace dos o unas pocas más, los compromisos diez a dieciséis al día y Costos por recurso unas pocas más al día |
| Azure | Las primeras 1,000,000 lecturas de métricas al mes de cada suscripción son gratuitas, luego $0.01 por cada 1,000 |
| Google Cloud | Las primeras 1,000,000 series temporales leídas al mes son gratuitas, luego $0.50 por millón |
| Costos de Google Cloud | BigQuery factura la consulta de tu exportación de facturación: el primer 1 TiB al mes es gratuito, luego $6.25 por TiB |

Las métricas clave de un espacio de nombres de Service Bus o Event Hubs se leen para cada una de sus colas, temas y event hubs, divididas por la dimensión `EntityName`, en la misma única llamada por espacio de nombres y lectura: con una lectura cada 5 minutos, un espacio de nombres de 50 colas cuesta 12 llamadas por hora, lo mismo que uno de una sola cola. Una lectura toma hasta 1,000 por espacio de nombres, y lo dice cuando hay más. Las métricas de cada una aparecen en su página en [Colas](/docs/telemetry/queues#azure-service-bus), asignadas como las asigna el receptor `azure_monitor` del colector, y cuando ese receptor también lee una métrica de una cola, se conservan sus cifras y se dejan fuera las de la conexión, así que nada se cuenta dos veces.

Las `Requests` de una Container App se leen una vez por categoría de código de estado, para que su página distinga sus respuestas 5xx, en una llamada propia que comparten las Container Apps de una suscripción y región: con una lectura cada 5 minutos, hasta 50 Container Apps cuestan 12 llamadas por hora más, lo mismo que una sola.

Las métricas de Azure Monitor se leen como Microsoft recomienda para quien lee muchos recursos. Los recursos de una suscripción, región y tipo que se leen con las mismas métricas comparten llamadas `metrics:getBatch` de hasta 50, cada llamada pide solo agregaciones con las que se ofrece cada una de sus métricas, y como máximo 4 llamadas se ejecutan a la vez en una región de una suscripción, menos mientras Azure diga que está ocupado. Una llamada que Azure limita se repite tras una espera, o tanto como Azure pida, y una métrica para la que Azure estaba demasiado ocupado se vuelve a pedir en la misma lectura y en la siguiente. Una métrica que Azure dice no ofrecer para un recurso no se vuelve a pedir durante un día. Un recurso que Azure Monitor no puede resolver tampoco se vuelve a pedir durante un día, y una lectura nombra todos esos recursos en una sola advertencia, mientras que los demás recursos de su lote se siguen leyendo, de uno en uno si Azure rechazó el lote. Azure Monitor no guarda métricas de la propia interfaz de red de un punto de conexión privado, así que nunca se le piden. Leer por lotes requiere el rol **Monitoring Reader** en la propia suscripción, que el comando de configuración concede: donde la aplicación solo lo tiene en algunos recursos, estos se leen de uno en uno y la lectura lo indica. Encima de las métricas de un recurso, su página dice cuándo se leyeron por última vez, y **Mostrar por qué** enumera las que no se pudieron leer, con lo que respondió Azure.

Algunas métricas clave que Azure Monitor guarda como mucho cada cinco minutos, como la comprobación de estado de una aplicación de App Service y el almacenamiento de una cuenta de Azure Cosmos DB, se leen en una llamada propia cada 15 minutos, 3 puntos por llamada: con una lectura cada 5 minutos, un recurso así cuesta 4 llamadas más por hora, y un recurso sin ellas, nada más. La fila de cada una en la página de su recurso dice que llega cada 5 minutos; da a un monitor de una de ellas una ventana de 30 minutos o más. Entre sus llamadas, un recurso conserva sus últimos valores hasta que tienen 40 minutos, para que no aparezcan y desaparezcan de su página ni de su estado, y la tarjeta de cada uno dice la antigüedad de su valor. Una aplicación de App Service con comprobación de estado se juzga por ella: **Degradado** en cuanto una instancia no la supera, y **Con problemas** en cuanto menos de la mitad de sus instancias la superan. La página de una cuenta de Azure Cosmos DB empieza por el tamaño de sus datos, el tamaño de su índice y sus documentos. Azure Monitor guarda algunas métricas clave por hora, como la capacidad usada de una cuenta de Azure Storage: se leen una vez por hora, cuando tienen 2 horas, y se conservan hasta que tienen 4 horas. El uso del sistema de archivos de una aplicación de App Service, que Azure Monitor guarda en periodos de seis horas, llega cada 6 horas, de 12 a 18 horas después del periodo que mide, y se conserva hasta que tiene 19 horas.

El uso de memoria y de disco de una VM de Compute Engine no son métricas propias de Google Cloud: el [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) las informa desde dentro de la VM. OneUptime las lee de cada VM donde se ejecuta y juzga cuán llenos están su memoria y su disco más lleno; la página de una VM sin él dice que necesita el agente y enlaza a las instrucciones de Google para instalarlo. A un proyecto en el que ninguna VM lo ejecuta se le pregunta una vez por hora, no en cada lectura. A una VM que las informa se le ofrecen tres monitores recomendados más, cada uno sobre 15 minutos: su memoria al 95 % o más, y cualquiera de sus discos al 90 % o más y al 95 % o más. El incidente de cada uno da el comando `gcloud compute ssh` que muestra qué llena la VM, para ejecutarlo en Google Cloud Shell. A una VM sin el agente no se le ofrece ninguno de los tres.

La pestaña **Métricas** de un recurso enumera, en **Más métricas**, las demás métricas que su nube publica para él cuando eliges **Enumerar métricas**, lo que no cuesta nada. Con **Añadir**, OneUptime lee una de ellas junto con las métricas clave a partir de la próxima lectura, para ese recurso o para todos los recursos de su tipo que lee la conexión, de modo que puedas graficarla y crear alertas sobre ella como con una métrica clave; el cuadro de diálogo indica antes cuánto se añade a la factura. Una métrica con dimensiones también se puede añadir dividida por una de ellas, como `ApiName` en Azure o `AvailabilityZone` en un balanceador de carga de AWS, con una serie por cada valor, hasta 10 por recurso. En Google Cloud, que factura cada serie temporal que devuelve una lectura, OneUptime solo pide los 10 valores con más actividad de cada recurso, y comprueba cada hora cuáles son. Una VM que empieza a informar una métrica así, cuando el Ops Agent se ejecuta en ella, se lee desde su siguiente lectura. En una métrica cuyos valores Google Cloud no puede ordenar, los que tienen más actividad se buscan cada hora entre todos los valores, que Google Cloud factura: el cuadro de diálogo lo dice antes de añadirla y los cuenta en su coste. **Eliminar** nombra primero los monitores, widgets de panel, SLO y reglas de grabación que leen la métrica, cada uno como un enlace, ya que dejan de recibir datos nuevos una vez eliminada. Para una métrica añadida para todos los recursos de su tipo, **Eliminar** puede, en su lugar, conservarla solo para los recursos que leen, de modo que los demás dejan de costar. Se leen como máximo 10 métricas añadidas por recurso y 50 por conexión, y los Propietarios del proyecto y los Administradores del proyecto pueden añadirlas y eliminarlas. Cada sección de las métricas de un recurso también cuenta las métricas clave que este no reportó en el intervalo de tiempo mostrado: abre el recuento para ver desde cuándo faltan y el motivo probable, como una métrica que solo reporta una réplica o una lectura que la nube rechazó, junto con cómo solucionarlo.

Dos métricas clave que sus nubes declaran obsoletas ya no se leen: `ServerSideLatency` de una cuenta de Azure Cosmos DB, que sustituyen `ServerSideLatencyDirect` y `ServerSideLatencyGateway`, y `pubsub.googleapis.com/topic/send_message_operation_count` de un tema de Pub/Sub, que sustituye `pubsub.googleapis.com/topic/message_sizes_count`. Un monitor de Metrics que leía una de ellas lee ahora lo que la sustituye, y **Actividad reciente** en su **Vista general** dice qué cambió: un monitor de Cosmos DB lee la latencia que informa su cuenta, en modo directo o de puerta de enlace, con los mismos umbrales, y un monitor de Pub/Sub lee los mensajes publicados por minuto donde leía operaciones de publicación por segundo, así que cada umbral comparado con ella es 60 veces el que era. Revisa los criterios de un monitor trasladado. Los gráficos de un panel y la métrica de un SLO se trasladan de la misma manera. Uno que no se pudo trasladar, como un monitor de Pub/Sub que lee las publicaciones por su código de respuesta, sigue teniendo su métrica leída para él, y su **Vista general** dice qué leer en su lugar; uno de una cuenta de Cosmos DB que no había informado ninguna de las dos latencias se traslada dentro de la hora siguiente a que la cuenta informe una.

## Qué ves en OneUptime

- **La página de una cuenta.** En **Nube → Cuentas**, el resumen de una cuenta cuenta sus recursos por tipo y región y dice cuándo la leyó por última vez una conexión. Sus **Recursos** los enumeran, sus **Cambios** enumeran lo que cambió en ella, lo más reciente primero, y su **Topología** dibuja sus regiones, las redes que contienen y lo que se ejecuta en cada una, con los incidentes y alertas abiertos sobre los recursos a los que están vinculados. En **Cambios**, un cambio que hizo OneUptime AI dice **OneUptime AI**, con el incidente o la alerta que corrigió (salvo que sea privado), quién lo aprobó o que se ejecutó por su cuenta, y un enlace a su entrada en los **Actividad de IA** de la cuenta. Su **Feed** registra cómo llegó la cuenta a OneUptime, cuándo su agente de IA de la nube se conectó o se restableció, y quién cambió lo que OneUptime AI puede hacer en ella. Su vista **Conexiones** dibuja con qué está conectado cada recurso, a su alrededor: primero los recursos más conectados de la cuenta, luego el recurso que elijas, tu búsqueda o lo que necesita atención, y un clic lleva un recurso al centro. **Abrir en Topología** en la tarjeta **Recursos conectados** de un recurso lo abre ahí.
- **Los cambios de un recurso.** Un cambio se guarda como un evento de cambio vinculado al recurso que cambió y a su cuenta, y se dibuja como un marcador en los gráficos de métricas del recurso, junto con sus incidentes y alertas. Los gráficos filtrados a ningún recurso dejan fuera el registro de actividad de una cuenta en la nube, para que una cuenta muy activa no tape tus despliegues; los eventos de estado del proveedor siguen en ellos.
- **Incidentes y alertas.** Vincula un recurso en la nube a un monitor, un incidente o una alerta en sus recursos vinculados, y sus incidentes y alertas se enumeran en la página del recurso. Un monitor de sitio web, API, SSL, ping o puerto cuyo host lleva a un endpoint de un recurso, directamente o a través de su DNS, muestra el recurso en **Recursos en la nube sugeridos** en su tarjeta **Recursos vinculados**: selecciona **Vincular recurso** para vincularlo.
- **El estado de un recurso.** Cada lectura guarda el valor más reciente de las métricas clave de un recurso y las evalúa: un recurso muestra **En buen estado**, **Degradado** o **Con problemas**, con el motivo, como comprobaciones de estado que fallan o un almacenamiento casi lleno, y **Sin informar** cuando sus métricas se detienen. **Nube → Vista general** y la vista general de una cuenta enumeran lo que necesita atención, lo más urgente primero. La página de un recurso empieza por los números con que se lee su tipo, como la CPU, la memoria, la red y los discos de una máquina virtual, y uno que la última lectura no trajo muestra **No reportado**. Una lectura guarda el estado de un recurso en cuanto cambia, y los números de su página cuando uno de ellos se reduce a la mitad o se duplica, o cuando tienen 20 minutos de antigüedad.
- **Monitores recomendados.** Las **Recomendaciones** de una cuenta enumeran los monitores que OneUptime recomienda para sus recursos, por tipo de recurso, con los recursos a los que se aplica cada uno y cuántos lo tienen ya: añade uno a un recurso, o a todos los recursos de su tipo a la vez, y el menú lateral cuenta los que faltan por configurar. La pestaña **Recomendaciones** de un recurso ofrece los suyos. Cada monitor lee las métricas clave que lee la conexión, cada 5 minutos, sobre los últimos 30 minutos en AWS y los últimos 15 en Azure y Google Cloud, y está vinculado a su recurso. Una conexión que se lee con menos frecuencia da a cada monitor una ventana más larga, suficiente para juzgar cada valor que trae una lectura: leída cada hora, las últimas 2 horas. Un monitor creado antes de que cambiara el intervalo conserva su ventana. Un recuento, como los errores o las solicitudes limitadas, se suma en esa ventana, así que una cuenta que [transmite sus métricas](/docs/telemetry/cloud-streaming) y una que se lee alertan igual, la transmitida antes. Los días que le quedan a un certificado, que ACM publica dos veces al día, se leen una vez por hora: su monitor lee los últimos 2 días y alerta en cuanto al certificado le quedan 30 días o menos, o en cuanto ACM deja de publicarlos porque caducó. Las conexiones de una instancia de RDS se miden frente al 90 % del límite de conexiones de su clase y su motor. Mientras un [evento de mantenimiento](/docs/scheduled-maintenance/creating-events) contiene un recurso, sus monitores no abren incidentes ni alertas. A una aplicación de App Service con comprobación de estado se le ofrecen dos más, sobre los últimos 30 minutos, porque Azure Monitor guarda su métrica cada cinco minutos: uno para una instancia que la falla y otro para cuando menos de la mitad de sus instancias la superan, y cada incidente da el comando para Azure Cloud Shell que nombra la instancia que falla.
- **Lo que cuestan las cuentas.** **Nube → Gasto → Costos** dibuja el gasto de cada día y adónde va, **Nube → Gasto → Ahorros** enumera las formas de gastar menos, **Nube → Gasto → Presupuestos** te avisa antes de que un mes, un trimestre o un año cueste más de lo debido, y **Nube → Gasto → Previsión** dice lo que los próximos meses van camino de costar: [Costos y ahorros en la nube](/docs/telemetry/cloud-costs).

## Acciones de ahorro

La misma conexión puede permitir que OneUptime aplique los ahorros que encuentra: los que aprueba un propietario, los que aplica una regla de IA para ahorros y las detenciones de una programación fuera de horario ([Costos y ahorros en la nube](/docs/telemetry/cloud-costs#aplicar-ahorros)). En **Más campos**, **Acciones de ahorro** está en **Desactivado** hasta que elijas otra cosa, y el comando que muestra el formulario cambia en consecuencia:

| Acciones de ahorro | Qué puede cambiar OneUptime | Qué añade el comando |
| --- | --- | --- |
| **Desactivado** | Nada: la conexión solo lee. | Nada |
| **Detener, iniciar y limpiar** | Detener e iniciar instancias y bases de datos, cambiar un volumen gp2 a gp3, eliminar un disco sin conectar tras una instantánea final y volver a crearlo a partir de ella, eliminar una instantánea antigua o una imagen sin uso, y liberar una dirección sin uso | AWS: la política insertada `OneUptimeSavingsActions` en el rol o el usuario. Azure: el rol personalizado **OneUptime Savings Actions** en cada suscripción. Google Cloud: el rol personalizado `oneuptimeSavingsActions` en cada proyecto, y la API de Compute Engine activada |
| **Detener, iniciar, limpiar y cambiar el tamaño** | Todo lo anterior, y cambiar el tamaño de una instancia o base de datos al recomendado, lo que la reinicia | Lo mismo, con el cambio de tamaño |

La política y los roles permiten estas acciones, y nada más:

| Nube | Detener, iniciar y limpiar | Cambiar el tamaño |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

En AWS, `ec2:CreateTags` solo se permite mientras se crea una instantánea o un volumen, para marcar lo que OneUptime creó con el cambio al que corresponde. Nada cambia por sí solo: cada cambio espera la aprobación de un propietario, una regla de IA para ahorros o una programación. Para retirar el acceso, pon **Acciones de ahorro** en **Desactivado** y elimina la política o el rol; un cambio pedido después falla, dice por qué y no cambia nada.

## Permitir que la IA corrija problemas

OneUptime AI lee cada cuenta conectada mientras investiga, con el acceso de solo lectura de arriba. Para que también pueda corregir problemas, como reiniciar un servicio, aumentar su capacidad o revertirlo, abre la cuenta en **Nube → Cuentas** y selecciona **Permitir que la IA corrija problemas** en la tarjeta **Agente de IA** de su **Vista general**.

El cuadro de diálogo hace una sola pregunta, **¿Hasta dónde puede llegar la IA?**: **Preguntarme primero**, la opción predeterminada, en la que OneUptime AI propone cada corrección y una persona la aprueba con un clic, o **Aplicar por su cuenta las correcciones seguras**, en la que los cambios seguros se ejecutan por sí solos y los más arriesgados siguen esperando aprobación. Todo lo demás tiene un valor predeterminado seguro en **Más campos**. Después muestra un solo comando, escrito para esta cuenta: ejecútalo en AWS CloudShell, Azure Cloud Shell o Google Cloud Shell, con la sesión iniciada como alguien que pueda crear roles en la cuenta. El comando crea un rol que solo puede hacer los cambios activados e inicia con él el agente de IA de la nube en tu cuenta. El agente se conecta por sí solo en pocos minutos, y el cuadro de diálogo lo indica: no hay nada que volver a pegar.

El comando incluye una clave creada solo para el agente de esta cuenta, que sirve durante un día hasta que el agente se conecta con ella: vuelve a abrir el cuadro de diálogo para obtener una nueva. Solo quien puede restablecer el agente y editar la cuenta recibe una.

En una cuenta de AWS que encontró una conexión que lee una AWS Organization, el cuadro de diálogo también pregunta **¿Qué cuentas?**: **Todas las cuentas de la organización** configura un agente en cada una de sus cuentas con un solo comando en el AWS CloudShell de la cuenta de administración, cada agente con su propia clave y el mismo rol de privilegios mínimos, y muestra qué agentes se conectaron.

El agente se ejecuta todo el mes en tu cuenta, facturado por tu nube a sus precios de lista. En Google Cloud se ejecuta en una pequeña VM propia, en una red que no deja entrar nada; para un proyecto cuya organización no permite a ninguna VM una dirección IP externa, elige **Cloud Run** en **Dónde se ejecuta el agente**, en **Más campos**:

| Nube | Qué se ejecuta | Aproximadamente |
| --- | --- | --- |
| AWS | Una tarea de ECS Fargate de 0.25 vCPU y 0.5 GB, y su dirección IPv4 pública, a los precios de `us-east-1` | $13 al mes |
| Azure | Una réplica de Container Apps de 0.25 vCPU y 0.5 GiB, tras la concesión gratuita mensual de la suscripción de 180,000 vCPU-segundos y 360,000 GiB-segundos | $14 al mes |
| Google Cloud | Una VM `e2-micro` de Compute Engine, con su disco de arranque estándar de 10 GB y su dirección IPv4 externa, a los precios de `us-central1`. El nivel gratuito de Google Cloud cubre una VM `e2-micro` al mes en `us-central1`, `us-west1` y `us-east1` | $10 al mes |
| Google Cloud, en Cloud Run | Una instancia de Cloud Run de 1 vCPU y 0.5 GiB con la CPU siempre asignada, que ocupa una vCPU completa, tras el nivel gratuito mensual de 240,000 vCPU-segundos y 450,000 GiB-segundos | $45 al mes |

Qué puede cambiar el agente, cómo se clasifica y se deshace cada cambio, y cómo leer sus registros: [Agentes de IA para la infraestructura](/docs/ai/infrastructure-ai-agents#en-una-cuenta-en-la-nube).

## Solución de problemas

:::details La prueba dice que la clave o el secreto no se aceptaron
Copia todo lo que imprimió el comando y pégalo de nuevo. Una clave creada hace un minuto puede tardar un minuto en funcionar. Un secreto de Azure vencido también se rechaza: ejecuta de nuevo el comando.
:::

:::details La prueba inicia sesión, pero no puede leer
Ejecuta de nuevo el comando: concede los roles que necesita OneUptime. En AWS, ejecuta el comando que muestra el formulario para este proyecto: un rol creado para otro proyecto confía en el ID externo de ese proyecto, no en el de este.
:::

:::details El rol deja que OneUptime inicie sesión sin el ID externo de tu proyecto
Su política de confianza no exige el ID externo de tu proyecto con la condición `sts:ExternalId`, así que cualquier proyecto que conozca el ARN del rol podría leer tu cuenta a través de OneUptime, y OneUptime no usa el rol. Añade la condición que muestra el mensaje a la instrucción que confía en OneUptime, o ejecuta de nuevo el comando y conecta el rol que imprime. Una prueba vuelve a comprobar el rol al momento y, en cuanto la supera, las lecturas usan el rol enseguida; sin una prueba, vuelven a comprobarlo en menos de una hora.
:::

:::details Google Cloud no deja que el comando cree una clave
Una directiva de organización, `iam.disableServiceAccountKeyCreation`, puede prohibir las claves de cuenta de servicio. Pide al administrador de tu organización una excepción para el proyecto, o [envía las métricas con tu propio recopilador](/docs/telemetry/cloud-resources).
:::

:::details No aparece ningún recurso
La primera lectura enumera cada recurso de la cuenta, informe métricas o no. Si una conexión no funciona, **Ver error** en **Nube → Conectar** dice por qué falló su última lectura.
:::

:::details Faltan algunas cuentas de la organización
Una conexión lee hasta 50 cuentas, suscripciones o proyectos, y cada lectura lo indica cuando hay más. Conecta las demás con una conexión propia.
:::

:::details Una lectura tiene advertencias
Una lectura que funciona puede dejar algo fuera, como una métrica que la nube no devolvió para algunos recursos, o las colas de un espacio de nombres más allá de las primeras 1,000. En **Nube → Conectar**, el estado de la conexión indica entonces cuántas advertencias tuvo su última lectura: selecciónalas para leer cada una. Una advertencia de que Azure Monitor no pudo resolver algunos recursos los nombra, con lo que Azure respondió: Azure Monitor no tiene métricas de ellos, así que no se vuelven a pedir hasta un día después, mientras que los demás se leen como siempre.
:::

## Próximos pasos

:::cards
- [Recursos en la nube](/docs/telemetry/cloud-resources): Ejecuta tu propio OpenTelemetry Collector en su lugar, o transmite las métricas de CloudWatch.
- [Despliegues y cambios](/docs/telemetry/change-events): Cada cambio que registra OneUptime, y cómo los lee OneUptime AI.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Crea alertas sobre las métricas de un recurso.
:::
