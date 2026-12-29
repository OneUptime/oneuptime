# AWS Security Hub

Importa los hallazgos de [AWS Security Hub](https://aws.amazon.com/security-hub/) en los eventos de seguridad de OneUptime: los hallazgos de GuardDuty, Inspector, Macie e IAM Access Analyzer, las comprobaciones de controles propias de Security Hub y los hallazgos de los productos de socios. Allí los buscas junto a tus logs, trazas y métricas, los correlacionas con todas las demás fuentes y avisas a la guardia de los que importan. OneUptime los lee con una clave de acceso o un rol de IAM a los que permites una única acción de solo lectura, y no cambia nada en AWS. No hay ningún agente, regla de EventBridge ni exportación a S3 que configurar.

:::cards
- [Configurar la conexión](#configurar-la-conexión): Una política de IAM, una clave de acceso y el formulario de la conexión.
- [Iniciar sesión en un rol de IAM](#iniciar-sesión-en-un-rol-de-iam): Leer otra cuenta de AWS, o no guardar ninguna clave en OneUptime.
- [Qué se importa](#qué-se-importa): Cómo cada hallazgo se convierte en un evento de seguridad.
- [Cómo funciona el sondeo](#cómo-funciona-el-sondeo): La ventana que lee cada sondeo, y por qué se solapa 10 minutos con la anterior.
- [Solución de problemas](#solución-de-problemas): Qué significa cada error y qué cambiar.
:::

## Cómo funciona

```mermaid title="De un hallazgo a un evento de seguridad"
flowchart TB
    finding["Un servicio o una<br/>comprobación de<br/>control crea<br/>un hallazgo"] --> poll["OneUptime sondea<br/>en el intervalo de<br/>la conexión"]
    poll --> sign["Firma la solicitud<br/>con tu clave<br/>o tu rol"]
    sign --> list["Lista los hallazgos<br/>creados desde<br/>la última vez"]
    list --> event["Cada uno se guarda<br/>como Detection o<br/>Compliance Finding"]
```

Cada minuto, OneUptime sondea cada conexión habilitada cuyo intervalo de sondeo ha pasado. Un sondeo llama a `GetFindings` de Security Hub en tu región, firmando la solicitud con [Signature Version 4](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html), para los hallazgos creados desde el último sondeo. Guarda cada uno como un evento [OCSF](https://schema.ocsf.io/): una comprobación de control como un Compliance Finding (clase `2003`), y cualquier otro hallazgo como un Detection Finding (clase `2004`). Las reglas de detección, los monitores y los paneles lo tratan entonces como un evento de seguridad de cualquier otra fuente.

## Antes de empezar

- En OneUptime, el rol Propietario del proyecto, Administrador del proyecto o Administrador de seguridad. Los roles Miembro de seguridad y Visor de seguridad pueden ver las conexiones y su historial de ejecuciones, pero no cambiarlas.
- Una cuenta de AWS con Security Hub habilitado en la región que conectas. Security Hub es regional: una conexión lee los hallazgos que una cuenta tiene en una región.
- Para leer los hallazgos de todas las cuentas y regiones a través de una sola conexión, la cuenta de administrador delegado de Security Hub, en su región de origen, con la [agregación entre regiones](https://docs.aws.amazon.com/securityhub/latest/userguide/finding-aggregation.html) activada. **Security Hub → Settings → Regions** muestra la región de origen.
- HTTPS saliente de la aplicación y los workers de OneUptime hacia `securityhub.<region>.amazonaws.com`, o `securityhub.<region>.amazonaws.com.cn` en China, y un reloj correcto en sus hosts: AWS rechaza una solicitud firmada con más de 5 minutos de desfase.
- Para iniciar sesión en un rol de IAM, también HTTPS saliente hacia AWS STS: `sts.us-east-1.amazonaws.com`, o `sts.us-gov-west-1.amazonaws.com` para las regiones de GovCloud y `sts.cn-north-1.amazonaws.com.cn` para China.

## Configurar la conexión

La conexión firma sus solicitudes con una clave de acceso de IAM. La identidad de la clave necesita una sola acción, `securityhub:GetFindings`, y nada más: la conexión nunca cambia un hallazgo. También puede [iniciar sesión en un rol de IAM](#iniciar-sesión-en-un-rol-de-iam) antes de leer, y en tu propio servidor puede [no guardar ninguna clave](#no-guardar-ninguna-clave-en-oneuptime).

:::steps
### Permitir leer los hallazgos

En la [consola de IAM](https://console.aws.amazon.com/iam/), abre **Policies → Create policy**, elige **JSON** y pega esta política. Ponle un nombre, por ejemplo `OneUptimeSecurityHubRead`:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "securityhub:GetFindings",
      "Resource": "*"
    }
  ]
}
```

`GetFindings` no se puede limitar a un recurso, así que `Resource` se queda en `*`. La política administrada `AWSSecurityHubReadOnlyAccess` también funciona, pero permite más.

### Crear una clave de acceso

1. Abre **Users → Create user**, ponle nombre al usuario, por ejemplo `oneuptime-security-hub`, deja desactivado el acceso a la consola y adjunta la política. Para los hallazgos de otras cuentas, hazlo en la cuenta de administrador delegado.
2. Abre el usuario, luego **Security credentials → Access keys → Create access key**, y elige **Third-party service**.
3. Copia el **ID de clave de acceso** y la **Clave de acceso secreta**. AWS solo muestra el secreto una vez.

### Añadir la conexión en OneUptime

Abre **Productos → Eventos de seguridad → Conexiones** (`/dashboard/{projectId}/security-events/connections`), haz clic en **Añadir conexión**, elige **AWS Security Hub** y haz clic en **Siguiente**. Rellena los ajustes de la tabla de abajo, haz clic en **Siguiente** y pega el secreto en **Clave de acceso secreta**.

### Probarla antes de guardar

Haz clic en **Probar esta configuración** en **Probar antes de guardar**. La prueba firma una solicitud con los valores del formulario, sin guardar nada, así que una clave equivocada o un permiso que falta aparece antes de que exista la conexión. Después haz clic en **Siguiente**, dale un **Nombre** a la conexión y créala.
:::

| Ajuste | Qué introducir |
| --- | --- |
| **Región** | El código de la región, por ejemplo `us-east-1`, `eu-central-1` o `us-gov-west-1`: para los hallazgos de otras cuentas, la región de origen de la cuenta de administrador. |
| **Cómo inicia sesión OneUptime** | Con una **Clave de acceso**, o como **Identidad de AWS de este servidor**, que no guarda ninguna clave. El formulario solo lo pregunta en un servidor que [lo permite](#no-guardar-ninguna-clave-en-oneuptime). |
| **ID de clave de acceso** | El ID de la clave: de 16 a 128 letras o cifras, normalmente 20, que empiezan por `AKIA`, o por `ASIA` para credenciales temporales. |
| **ARN del rol de IAM** | Opcional: el rol en el que OneUptime [inicia sesión](#iniciar-sesión-en-un-rol-de-iam) antes de leer. Con una clave de acceso está en **Más campos**. |
| **Clave de acceso secreta** | El secreto de la clave. Se cifra, la API nunca lo devuelve y nunca se vuelve a mostrar. Sustitúyelo con **Actualizar credenciales** en la conexión. |
| **Token de sesión** | Solo para credenciales temporales, que lo necesitan: una clave `ASIA` se rechaza sin él, y una clave `AKIA` se rechaza con él. |

Las credenciales temporales de `aws sts assume-role` o `aws sts get-session-token` caducan, tras 12 horas como mucho para un rol asumido, y el sondeo se detiene hasta que pegues unas nuevas con **Actualizar credenciales**. Para seguir sondeando sin intervención, deja que OneUptime [inicie sesión en el rol por sí mismo](#iniciar-sesión-en-un-rol-de-iam), o usa una clave de larga duración con esta política acotada, rotada según tu propio calendario. Para pasar de credenciales temporales a una clave de larga duración, escribe la clave nueva en **Actualizar credenciales** y activa **Eliminar el campo Token de sesión almacenado**.

El paso **Sondeo** también tiene una **Descripción** opcional, el **Intervalo de sondeo (minutos)**, un número entero de `1` a `1440` que empieza en `5`, y **Habilitado**, que empieza activado.

## Iniciar sesión en un rol de IAM

Una conexión puede iniciar sesión en un rol de IAM antes de leer, por ejemplo un rol de la cuenta de administrador de Security Hub cuando tu clave de acceso pertenece a otra cuenta. Cada sesión con el rol dura una hora, y OneUptime obtiene la siguiente antes de que termine.

:::steps
### Crear el rol

En la cuenta cuyos hallazgos quieres leer, crea un rol con la política `OneUptimeSecurityHubRead` de [Configurar la conexión](#configurar-la-conexión) y una política de confianza como esta:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

El formulario tiene la tuya lista para copiar, con el ID externo propio de tu proyecto: bajo **ARN del rol de IAM**, abre **Configurar el rol en AWS**. Con una clave de acceso, pon la cuenta de AWS de la clave en lugar de `123456789012`.

### Permitir que OneUptime inicie sesión en él

Asocia esta política, con el ARN de tu rol, al usuario de la clave de acceso, o al rol con el que se ejecuta tu servidor de OneUptime:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "sts:AssumeRole",
      "Resource": "arn:aws:iam::123456789012:role/OneUptimeSecurityHub"
    }
  ]
}
```

No necesita nada más: es el rol el que lee los hallazgos.

### Introducir el rol

Introduce el ARN del rol como **ARN del rol de IAM** en el formulario de la conexión y haz clic en **Probar esta configuración**. **Sign in to the IAM role** es una comprobación aparte, así que ves qué lado hay que corregir.
:::

El ID externo es propio de tu proyecto y no es un secreto. Cuando OneUptime inicia sesión como su propio servidor, rechaza un rol cuya política de confianza no exige ese ID: todos los proyectos del servidor inician sesión como la misma identidad, así que cualquiera de ellos que conozca el ARN del rol podría leer tu cuenta. La comprobación se hace aproximadamente una vez al día, y aparece en el CloudTrail del rol como un `AccessDenied` para `sts:AssumeRole`.

## No guardar ninguna clave en OneUptime

En un servidor que administras tú, una conexión puede iniciar sesión como la identidad de AWS que el servidor ya tiene, por ejemplo el rol de IAM de su pod en Amazon EKS. No se guarda ninguna clave, y las credenciales se renuevan solas. [Iniciar sesión con el rol de IAM del servidor](/docs/emails/email-providers#iniciar-sesión-con-el-rol-de-iam-del-servidor) muestra cómo ejecutar OneUptime con un rol en Amazon EKS, ECS y EC2, y fuera de AWS.

> [!WARNING]
> El servidor tiene una sola identidad de AWS para todos sus proyectos. En cuanto lo permites, cualquiera que pueda añadir una conexión, en cualquier proyecto, puede leer los hallazgos que esa identidad puede leer. Déjalo desactivado cuando haya proyectos en el servidor que pertenezcan a personas que no deberían verlos. OneUptime Cloud nunca lo permite.

Está desactivado hasta que quien administra el servidor lo permite:

:::tabs
@tab Docker Compose
Establécelo en `config.env` y después ejecuta `npm start`:

```bash title="config.env"
SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY=true
```
@tab Kubernetes
Establécelo en tus valores de Helm y después ejecuta `helm upgrade`:

```yaml title="values.yaml"
securityEventConnections:
  allowServerAwsIdentity: true
```
:::

El formulario de la conexión pregunta ahora **Cómo inicia sesión OneUptime**. Elige **Identidad de AWS de este servidor** y no pide ninguna clave. Sin un **ARN del rol de IAM**, el propio rol del servidor lee los hallazgos y necesita la política `OneUptimeSecurityHubRead`. Con uno, OneUptime inicia sesión primero en ese rol. Cuando el servidor tiene una clave de acceso de [Cloud Connect](/docs/telemetry/cloud-accounts) en `CLOUD_CONNECT_AWS_ACCESS_KEY_ID`, es el usuario de esa clave el que inicia sesión en el rol.

Si vuelves a desactivar el ajuste, estas conexiones se detienen en su siguiente sondeo. Da a cada una una clave de acceso para que continúe.

### Con Terraform

La misma conexión en el [proveedor de Terraform](/docs/terraform/index). No hay ninguna clave que guardar, así que `secrets` es un objeto vacío:

```hcl title="security-hub.tf"
resource "oneuptime_security_event_connection" "security_hub" {
  name           = "Security Hub"
  provider_value = "aws-security-hub"

  config = jsonencode({
    region     = "us-east-1"
    authMethod = "server-identity"
    roleArn    = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub"
  })
  secrets = jsonencode({})
}
```

Para iniciar sesión con una clave de acceso, omite `authMethod`, añade `accessKeyId` a `config` y pon `secretAccessKey` en `secrets`. `roleArn` es opcional en ambos casos.

## Qué se importa

Cada hallazgo se convierte en un evento, con el proveedor `Amazon Web Services` y el producto `AWS Security Hub`. Un hallazgo con un objeto `Compliance`, una comprobación de control frente a un estándar como AWS Foundational Security Best Practices o CIS, se convierte en un Compliance Finding (clase OCSF `2003`). Cualquier otro hallazgo se convierte en un Detection Finding (clase OCSF `2004`).

| Campo del hallazgo | Columna de OneUptime |
| --- | --- |
| `Id`, un ARN para los hallazgos que crea AWS | UID del evento, que también sirve para descartar duplicados |
| `CreatedAt`, si no `UpdatedAt`, si no `FirstObservedAt` | Hora del evento |
| `Title` | Nombre de la regla |
| `GeneratorId`, como el tipo de hallazgo de GuardDuty o el ID del control | ID de la regla |
| `Title`, si no `Description` | Mensaje |
| `Severity.Label`, si no un tramo de `Severity.Normalized` | Gravedad |
| `Workflow.Status`: `NEW`, `NOTIFIED`, `RESOLVED` o `SUPPRESSED`, si no el antiguo `WorkflowState` | Estado |
| `Types` bajo `TTPs/`: `TTPs/Initial Access/...` se convierte en `TA0001` | Tácticas y técnicas de MITRE ATT&CK |
| El usuario de IAM de un recurso de clave de acceso o de usuario, `Network.SourceIpV4` o `SourceIpV6`, `Process.Name` o `Process.Path` | Usuario, IP y proceso del actor |
| `Process.Name` y `Process.Path` | Nombre y ruta del proceso. Un hallazgo no indica ni la línea de comandos ni el proceso padre. |
| El ID de instancia de un recurso `AwsEc2Instance`, `Network.DestinationIpV4` o `DestinationIpV6`, `Network.DestinationPort`, el primer `Resources[].Id` | Host, IP, puerto y recurso del destino |
| Esos, cada `Resources[].Id`, `AwsAccountId`, los dominios de la red, los nombres de malware y los valores de inteligencia de amenazas | Observables |
| El hallazgo entero, aplanado en claves con puntos, como `Compliance.Status` y `Remediation.Recommendation.Url` | `attributes` |

Cuando un hallazgo no tiene `Severity.Label`, decide `Severity.Normalized`: `0` es Informational, de `1` a `39` Low, de `40` a `69` Medium, de `70` a `89` High, y de `90` a `100` Critical. Un hallazgo que Security Hub actualiza más tarde, con un nuevo `Workflow.Status` o un control que ahora pasa, conserva su `Id`, así que no se vuelve a importar: el evento conserva el hallazgo tal como era al importarse.

## Cómo funciona el sondeo

Cada sondeo lista los hallazgos creados en su ventana, de más antiguos a más nuevos, 100 por página, y sigue `NextToken` hasta leer toda la ventana:

```text
POST https://securityhub.{region}.amazonaws.com/findings
    {"Filters": {"CreatedAt": [{"Start": "{window start}", "End": "{window end}"}]},
     "SortCriteria": [{"Field": "CreatedAt", "SortOrder": "asc"}],
     "MaxResults": 100}
```

- **La hora de creación es el cursor.** Los hallazgos se listan por `CreatedAt`, nunca por `FirstObservedAt`. GuardDuty crea un hallazgo cuando ha visto suficiente actividad, y una comprobación de control cuando Security Hub comprueba el recurso por primera vez, horas o días después de que empezara la actividad. Un cursor sobre la hora de observación se los saltaría.
- **El primer sondeo mira 24 horas atrás**, para que una conexión nueva muestre enseguida sus hallazgos recientes.
- **Cada sondeo posterior empieza 10 minutos antes del cursor guardado.** `CreatedAt` lo fija el servicio que encontró el problema, y el hallazgo llega a Security Hub más tarde: GuardDuty envía los hallazgos nuevos en menos de cinco minutos, y una entrega fallida a través de EventBridge se reintenta durante hasta 24 horas. El solapamiento lee esos hallazgos en el siguiente sondeo. Una vez por hora, un sondeo también vuelve a leer las 3 horas anteriores al cursor, y su comprobación **Read late records** dice lo que encontró, así que un hallazgo que llega a Security Hub hasta con 2 horas de retraso se lee en aproximadamente una hora. Uno que llega más de 2 horas después de su `CreatedAt` puede quedar detrás del cursor: importa su intervalo de tiempo para recuperarlo.
- **Un sondeo lee como mucho 24 horas más allá del cursor.** Una conexión cuyo cursor se quedó atrás se pone al día en una serie de ventanas de 24 horas, y su **Salud** indica **Poniéndose al día**.
- **Los duplicados se descartan por el `Id` del hallazgo** dentro del proyecto, para que el solapamiento, una ventana reintentada y una importación nunca guarden un hallazgo dos veces.

### Cuando una ventana contiene más de lo que un sondeo puede leer

Un sondeo envía como mucho 20 solicitudes de 100 hallazgos: 2.000 hallazgos. Cuando una ventana contiene más, la ejecución es **Parcial**, con un aviso como este:

```text
Stopped after 20 findings requests (the per-run request limit) before the window was fully read. The last finding read was created at 2026-09-14T08:12:44.000Z.
```

Los hallazgos se leen de más antiguos a más nuevos, así que OneUptime mueve el cursor a la hora de creación del último hallazgo leído, y el siguiente sondeo empieza ahí, sin el solapamiento de 10 minutos, con la misma longitud de ventana. Una cuenta con mucha actividad se pone al día unos 2.000 hallazgos por sondeo, en lugar de volver a leer los mismos. El solapamiento vuelve cuando el cursor ha avanzado 10 minutos más allá de ese punto.

Cuando una ejecución no consigue avanzar en absoluto más allá del cursor guardado, por ejemplo porque los 10 minutos de solapamiento por sí solos contienen más de 2.000 hallazgos, OneUptime acorta la ventana en su lugar:

1. **Reducir.** El siguiente sondeo lee una ventana de la mitad de largo, desde el mismo punto de partida, y sigue reduciéndola a la mitad hasta que una ventana se lee entera, hasta un minuto. El aviso de la ejecución lo dice: `This window holds more records than one poll can read; the next poll reads a {n} minute window from the same starting point.`
2. **Volver a crecer.** Cuando una ventana se lee entera, la siguiente vuelve a ser el doble de larga, hasta 24 horas.
3. **Pasar más allá de un único minuto.** Si incluso un minuto contiene más de lo que un sondeo puede leer, el sondeo lo pasa de largo, para que sigan llegando los hallazgos más nuevos, y el solapamiento de los sondeos posteriores ya no vuelve a él. La ejecución sigue siendo **Parcial**, y **Último error** indica `More records were created in the one minute from {cursor} to {end} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.` Importa ese minuto con **Importar este intervalo de tiempo** para recuperar lo que una ejecución puede leer.

Una ejecución que falla del todo, con un error de AWS, conserva el cursor y la longitud de ventana, y el siguiente sondeo vuelve a leer la misma ventana. La única excepción es una solicitud que agotó el tiempo: el cursor se queda, pero la siguiente ventana es la mitad de larga, porque una ventana demasiado pesada para responder a tiempo agotaría el tiempo en cada intento. Cambiar el **Intervalo de sondeo (minutos)** no cambia nada de esto: decide cada cuánto empieza un sondeo, no dónde empieza su ventana.

### Ejecutar, previsualizar e importar a demanda

Haz clic en **Diagnósticos** en una conexión para ver sus ejecuciones recientes y trabajar con ella a mano. Quien puede cambiar la conexión puede iniciar estas acciones; quien puede verla puede leer el historial.

- **Ejecutar ahora** inicia un sondeo de inmediato, con el cursor habitual, incluso cuando la conexión no está **Habilitado**.
- **Vista previa de hallazgos** lee un intervalo de tiempo de hasta 7 días y no importa nada.
- **Importar este intervalo de tiempo** importa un intervalo de hasta 7 días, después de que lo confirmes, sin mover el cursor. Los hallazgos ya importados se omiten.
- **Copiar diagnósticos** en una ejecución copia su informe para soporte. Nunca incluye credenciales.

## Probar conexión

**Probar conexión** en la fila de una conexión, y **Probar esta configuración** en el formulario, se ejecutan en el proceso de la API, no en un worker en segundo plano, para que una prueba responda incluso cuando el problema son los workers. Hace estas comprobaciones, en orden:

| Comprobación | Qué comprueba |
| --- | --- |
| **Configuración** | Cada ajuste está presente y bien formado. No se contacta con nada cuando esto falla. |
| **Authenticate with AWS** | AWS acepta una solicitud `GetFindings` firmada para un hallazgo creado en las últimas 24 horas. AWS comprueba la firma antes que la política de IAM, así que un rechazo de la política sigue pasando esta comprobación: la clave es correcta. Con un rol: AWS acepta la identidad que inicia sesión en él. |
| **Sign in to the IAM role** | Solo con un rol: su política de confianza deja entrar a OneUptime con el ID externo de tu proyecto. |
| **Read findings** | Security Hub responde a esa solicitud: la identidad puede llamar a `securityhub:GetFindings`, y Security Hub está habilitado en la región. |
| **Findings available to import** | Cuántos hallazgos se crearon en las últimas 24 horas y en los últimos 7 días, una página de 100 cada uno, así que `100+` significa más. Ninguno en 7 días es un aviso, no un fallo. |
| **Background workers**, **Poll scheduler**, **Security event storage** | El lado del propio OneUptime: un proceso toma los trabajos de la cola Worker, el trabajo de sondeo se ejecuta cada minuto y el almacén de eventos de seguridad responde. |
| **Sondeo programado** | Para una conexión guardada: el sondeo está activado, ninguna ejecución está atascada esperando a un worker y los sondeos se ejecutan a tiempo. |

Cada solicitud de una prueba tiene un plazo de 20 segundos. Una prueba nunca importa nada ni mueve el cursor, y cada comprobación que falla dice qué cambiar.

## Solución de problemas

El **Último error** de la conexión guarda el mensaje de error completo, con las credenciales ocultas, tras un prefijo que nombra el paso que falló. Cuando una conexión tiene un error, selecciona **Ver error** en su columna **Acciones** para leerlo, y **Copiar error** en el cuadro de diálogo para copiarlo. Un mensaje que empieza por `AWS Security Hub findings request` trata de la lectura de los hallazgos: busca lo que sigue. Los demás tratan del inicio de sesión en un rol, o como el servidor.

:::details Último error nombra un rol, la clave de acceso o la identidad de AWS del servidor
- `AWS did not let the access key sign in to the role` o `AWS did not let OneUptime sign in to the role`: el rol no existe, su política de confianza nombra otra cuenta u otro ID externo, o la identidad que inicia sesión no tiene permitido `sts:AssumeRole` sobre él. Compara ambas políticas con [Iniciar sesión en un rol de IAM](#iniciar-sesión-en-un-rol-de-iam).
- `The role lets OneUptime sign in without your project's external ID`: añade la condición `sts:ExternalId` de **Configurar el rol en AWS** a la política de confianza del rol. Después ejecuta **Probar conexión**, que vuelve a comprobar el rol al momento.
- `AWS did not accept the access key`: está mal escrita, eliminada o desactivada, o sus credenciales temporales han caducado. Guarda una nueva con **Actualizar credenciales**.
- `This OneUptime does not let connections sign in as its own AWS identity`: el ajuste del servidor está desactivado. Pide a quien lo administra que [lo permita](#no-guardar-ninguna-clave-en-oneuptime), o da a la conexión una clave de acceso.
- `This server has no AWS credentials of its own that work` o `AWS did not accept this server's own AWS credentials`: el servidor no se ejecuta con ningún rol de IAM, o sus credenciales son incorrectas. El registro del servidor dice qué intentó.
- `AWS did not answer while OneUptime signed in to the role`: revisa el DNS, los firewalls y los proxies entre la aplicación y los workers de OneUptime y AWS STS, cuyas direcciones están en [Antes de empezar](#antes-de-empezar).
:::

:::details Último error dice `failed (HTTP 401)` o `failed (HTTP 403)`
AWS rechazó la solicitud. El mensaje cita el código de error de AWS, o las propias palabras de AWS cuando no envió ningún código:

- `AccessDeniedException`, o `is not authorized to perform`: la clave es correcta, pero su identidad no puede llamar a `securityhub:GetFindings`. Adjunta la política de [Configurar la conexión](#configurar-la-conexión). Un límite de permisos o una política de control de servicios también puede denegarlo.
- `InvalidAccessException`, o `is not subscribed to AWS Security Hub`: Security Hub no está habilitado para esta cuenta en esta **Región**, o la cuenta no es su administradora allí.
- `InvalidSignatureException` o `SignatureDoesNotMatch`, o `The request signature we calculated does not match`: la **Clave de acceso secreta** no pertenece al **ID de clave de acceso**. Crea una clave de acceso nueva y guárdala con **Actualizar credenciales**.
- `UnrecognizedClientException` o `InvalidClientTokenId`, o `The security token included in the request is invalid`: AWS no conoce el **ID de clave de acceso**. Está mal escrito, eliminado, desactivado o es de otra partición, o es una clave temporal sin su **Token de sesión**.
- `ExpiredTokenException`, o `The security token included in the request is expired`: las credenciales temporales caducaron. Emite unas nuevas, o cambia a una clave de larga duración.
- `RequestTimeTooSkewed` o `RequestExpired`, o `Signature expired`: el reloj de los hosts de OneUptime tiene más de 5 minutos de desfase. Corrige NTP en los hosts de la aplicación y de los workers.
- Ningún código: AWS no dijo si lo rechazó la clave o la política. Comprueba primero la clave, luego la política.
:::

:::details Último error dice `failed (HTTP ...)` con otro estado
- `HTTP 404`: ningún endpoint de Security Hub respondió en esta **Región**. Compárala con el menú de regiones de la consola de AWS: `us-east-1`, no `us-east1` ni `N. Virginia`.
- `HTTP 429`: la cuenta alcanzó el límite de Security Hub, 3 solicitudes `GetFindings` por segundo en una región. El siguiente sondeo lo vuelve a intentar. Si sigue pasando, busca otra herramienta u otra conexión que lea la misma cuenta y región.
- `HTTP 5xx`: Security Hub tuvo un problema por su parte. El siguiente sondeo lo vuelve a intentar.
- `HTTP 400`: Security Hub rechazó la consulta, que construye OneUptime, no tus ajustes. Envía el mensaje al soporte de OneUptime.
:::

:::details Último error dice `returned` o `did not complete`
- `returned a non-JSON body` o `returned an unrecognized response shape`: respondió algo distinto de Security Hub, por ejemplo la página de inicio de sesión de un proxy o una pasarela que reescribe las respuestas. Se notifica en lugar de tomarse como una ventana vacía, para que el cursor nunca pase de largo hallazgos que nadie leyó.
- `did not complete`: la solicitud no obtuvo respuesta: un tiempo de espera agotado, un nombre que no se resuelve, un certificado en el que OneUptime no confía, o una dirección rechazada. Los endpoints de Security Hub son públicos, así que revisa el DNS, los cortafuegos y los proxies entre la aplicación y los workers de OneUptime y `securityhub.<region>.amazonaws.com`.
:::

:::details Último sondeo indica Nunca y Último error está vacío
Ningún sondeo ha terminado para esta conexión. Ejecuta **Probar conexión**: sus comprobaciones **Background workers** y **Poll scheduler** nombran la causa. En una instalación autoalojada, la causa habitual es `DISABLE_QUEUE_WORKERS=true` en la aplicación, sin un despliegue de workers aparte que tome los trabajos: ponlo en `false`, o ejecuta el despliegue de workers (Helm: `worker.enabled: true`).
:::

:::details Una ejecución es Parcial
- `Stopped after 20 findings requests`: la ventana contenía más que los 2.000 hallazgos que lee una ejecución. No se pierde nada: el siguiente sondeo empieza después del último hallazgo leído. Una conexión que sigue **Parcial** sondeo tras sondeo se está poniendo al día con un atraso, y su **Último sondeo** y su **Último evento importado** siguen avanzando. Si nunca se pone al día, la cuenta crea más de 2.000 hallazgos por intervalo de sondeo: acorta el **Intervalo de sondeo (minutos)**.
- `More records were created in the one minute from ... than one poll can read`: el sondeo pasó de largo ese minuto. Impórtalo con **Importar este intervalo de tiempo** en **Diagnósticos**. Una importación lee tanto como un sondeo.
:::

:::details La prueba pasa, pero no se importa nada
Lee **Findings available to import** en el informe de la prueba. `0` en los últimos 7 días significa que Security Hub no creó ningún hallazgo en esta cuenta y región: comprueba que GuardDuty, Inspector o un estándar de seguridad está activado allí. Para ver los hallazgos de otras cuentas y regiones, conecta la cuenta de administrador en su región de origen.
:::

:::details Un hallazgo de la consola de Security Hub nunca llegó
Compara su `CreatedAt` con su `ProcessedAt`, cuando Security Hub lo recibió. Un hallazgo que llegó más de 2 horas después de su `CreatedAt` puede quedar detrás del cursor: importa su `CreatedAt` con **Importar este intervalo de tiempo**.
:::

## Qué obtienes

- **Búsqueda.** Filtra los hallazgos por gravedad, estado, regla, cuenta, recurso o cualquier observable en el explorador de eventos de seguridad, junto a todas las demás fuentes.
- **Correlación.** Los usuarios, instancias, IP, ARN de recursos e ID de cuenta de cada hallazgo se indexan como observables, así que una búsqueda encuentra todo lo que los menciona.
- **Reglas de detección.** Reglas Sigma que se ejecutan según una programación sobre tus eventos de seguridad, y abren alertas que avisan a la guardia.
- **Monitores.** Los monitores de eventos de seguridad cuentan los eventos que coinciden, por ejemplo los hallazgos críticos nuevos de GuardDuty o los controles fallidos, y abren incidentes o alertas por encima de un umbral.

Los eventos de seguridad se facturan como el resto de tu telemetría, por GB ingerido. Consulta los [precios](https://oneuptime.com/pricing).

## Próximos pasos

:::cards
- [Eventos de seguridad](/docs/telemetry/security-events): Busca, correlaciona y alerta sobre lo que importas.
- [Okta System Log](/docs/integrations/okta): Importa también los inicios de sesión de tu proveedor de identidad.
- [Roles](/docs/permissions/reference#roles): Lo que pueden ver y cambiar los roles Security.
- [Descripción general de integraciones](/docs/integrations/index): Las otras herramientas que puedes conectar.
:::
