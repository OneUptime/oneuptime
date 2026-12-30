# Proveedores de correo electrónico

Envía el correo de OneUptime a través de la API HTTPS de un proveedor de correo electrónico en lugar de un servidor SMTP: Amazon SES, SendGrid, Mailgun, Postmark o Resend. Un proyecto elige uno para una configuración SMTP, y una instalación autoalojada puede enviar todo su propio correo a través de uno. La API se alcanza por HTTPS en el puerto 443, así que el correo sale incluso desde redes que bloquean los puertos SMTP, y la clave de cada proveedor se guarda cifrada.

:::cards
- [Amazon SES](#amazon-ses): Una clave de acceso de IAM, un rol de IAM de tu cuenta de AWS o el propio rol de IAM del servidor, y la región en la que está verificado tu remitente.
- [SendGrid](#sendgrid): Una clave de API con acceso a Mail Send.
- [Mailgun](#mailgun): Una clave de API, el dominio de envío y su región.
- [Postmark](#postmark): El token de API del servidor.
- [Resend](#resend): Una clave de API con acceso de envío.
- [Variables de entorno](#definir-el-correo-del-servidor-con-variables-de-entorno): Define el correo de un servidor autoalojado desde los values de Helm o `config.env`.
- [Solución de problemas](#solución-de-problemas): Qué significa el rechazo de cada proveedor.
:::

## Elegir un proveedor

:::tabs
@tab Proyecto
En **Ajustes del proyecto > Notificaciones > Canales de notificación**, abre **Más ajustes** y haz clic en **Crear Configuración SMTP** en la tarjeta **Configuraciones de SMTP personalizado**. En el paso **Proveedor**, introduce un **Nombre** y elige el proveedor. El paso siguiente pide los ajustes de ese proveedor, y el paso **Remitente**, el **Correo del remitente** y el **Nombre de origen**. Una vez guardada la configuración, **Enviar correo de prueba** en su fila comprueba que funciona.
@tab Instancia autoalojada
En el Admin Dashboard, abre **Ajustes** y luego **Notificaciones > Correos**. En la tarjeta **Ajustes del servidor de correo**, haz clic en **Editar servidor** y elige el proveedor como **Tipo de servidor de correo electrónico**. Debajo aparece la tarjeta del proveedor, como **Ajustes de Amazon SES**: haz clic en su botón de edición, como **Editar Amazon SES**, y rellena los ajustes del proveedor y el paso **Remitente**. Mientras le falte algo, la tarjeta dice qué falta, y cada correo se rechaza indicando el ajuste que hay que rellenar. Un servidor que se despliega desde código puede definirlos con variables de entorno: consulta [Definir el correo del servidor con variables de entorno](#definir-el-correo-del-servidor-con-variables-de-entorno).
:::

| Proveedor | Qué pide | Adónde envía OneUptime |
| --- | --- | --- |
| Amazon SES | ID de clave de acceso, Clave de acceso secreta, Región | `https://email.<region>.amazonaws.com` (API v2 de SES) |
| SendGrid | Clave de API | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | Clave de API, Dominio, Región | `https://api.mailgun.net` o `https://api.eu.mailgun.net` |
| Postmark | Token de API del servidor | `https://api.postmarkapp.com/email` |
| Resend | Clave de API | `https://api.resend.com/emails` |

Cada correo se envía con su parte de texto, y sus imágenes (el logotipo de OneUptime, capturas de pantalla) como adjuntos en línea. Cuando un proveedor limita la velocidad a la que envías, o falla por su parte, OneUptime vuelve a intentarlo tras la espera que pide el proveedor; cualquier otro rechazo se guarda en los registros de notificación, con lo que respondió el proveedor.

## Amazon SES

:::steps
### Verificar el remitente

En la [consola de Amazon SES](https://console.aws.amazon.com/ses/), en la región desde la que vas a enviar, verifica en **Identities** la dirección desde la que envías o su dominio. Mientras tu cuenta esté en el sandbox de SES, verifica también cada destinatario, o solicita acceso de producción.

### Crear una clave de acceso

Crea un usuario de IAM para OneUptime con una política que permita `ses:SendEmail` sobre tu identidad, y luego crea una clave de acceso para él:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

Una instalación autoalojada en AWS puede prescindir de la clave e [iniciar sesión con el rol de IAM del servidor](#iniciar-sesión-con-el-rol-de-iam-del-servidor), con la misma política. La configuración de un proyecto también puede prescindir de ella e [iniciar sesión con un rol de IAM de tu cuenta de AWS](#iniciar-sesión-con-un-rol-de-iam-de-tu-cuenta-de-aws).

### Rellenar el paso Amazon SES

Deja **Clave de acceso** como **Tipo de autenticación** e introduce el **ID de clave de acceso**, la **Clave de acceso secreta** y la **Región** en la que está verificada tu identidad, como `us-east-1`.
:::

### Iniciar sesión con el rol de IAM del servidor

Una instalación autoalojada puede enviar su propio correo como un rol de IAM, sin guardar ninguna clave de acceso en OneUptime: en AWS, el rol que AWS da al servidor; en cualquier otro lugar, un rol con el que inicia sesión mediante IAM Roles Anywhere. Las credenciales caducan en cuestión de horas, y OneUptime obtiene otras nuevas antes de que caduquen. Esto es solo para el correo propio del servidor: el rol del servidor es la propia identidad de AWS del servidor, no la de un proyecto. La configuración de Amazon SES de un proyecto inicia sesión con una clave de acceso, o con [un rol de IAM de tu cuenta de AWS](#iniciar-sesión-con-un-rol-de-iam-de-tu-cuenta-de-aws).

Da al rol la política de arriba y luego ejecuta OneUptime con ese rol:

:::tabs
@tab Amazon EKS
Con los roles de IAM para cuentas de servicio, crea el rol con una política de confianza para el proveedor OIDC de tu clúster, y haz que el chart de Helm cree una cuenta de servicio con el ARN del rol. Los pods de la app y del worker de OneUptime se ejecutan con ella:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

Con EKS Pod Identity, crea en su lugar una asociación de Pod Identity entre el rol y esa cuenta de servicio, y omite la anotación.
@tab Amazon ECS
Establece el rol como **Task role** de la definición de tarea de OneUptime.
@tab Amazon EC2
Asocia el rol a la instancia como su perfil de instancia. Con OneUptime en Docker en la instancia, sube el límite de saltos de los metadatos de la instancia a 2, para que los contenedores puedan alcanzarlos:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
Fuera de AWS, en tus propios servidores o en otra nube, el servidor inicia sesión como un rol mediante IAM Roles Anywhere, que cambia un certificado X.509 por las credenciales del rol. En IAM Roles Anywhere, crea un trust anchor para tu autoridad de certificación y un perfil para el rol. Después, pon el asistente de credenciales de AWS, `aws_signing_helper`, en una carpeta junto con el certificado, su clave privada y un archivo de configuración de AWS cuyo perfil ejecute el asistente como su `credential_process`:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

Con Docker Compose, monta la carpeta en solo lectura e indica el archivo y el perfil en `docker-compose.override.yml`, junto a `docker-compose.yml`:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

Con el chart de Helm, monta la configuración, el certificado y su clave desde un Secret con `extraVolumes` y `extraVolumeMounts`, define `AWS_CONFIG_FILE` y `AWS_PROFILE` con `extraEnv` y pon el asistente en una imagen construida sobre la de OneUptime: un Secret admite como máximo 1 MB. OneUptime ejecuta el asistente sin shell, por su ruta completa, durante 30 segundos como máximo y solo desde un archivo de configuración que no puede modificar: se rechaza uno en el que podría escribir.
:::

Después, en el Admin Dashboard, haz clic en **Editar Amazon SES**, elige **Rol de IAM de este servidor** como **Tipo de autenticación** e introduce la **Región**. Al guardar, se quita cualquier clave de acceso guardada antes.

OneUptime busca las credenciales del servidor donde las buscan los SDK de AWS, en este orden: `AWS_ACCESS_KEY_ID` y `AWS_SECRET_ACCESS_KEY` en su entorno, el perfil de AWS que indique `AWS_PROFILE`, `AWS_CONFIG_FILE` o `AWS_SHARED_CREDENTIALS_FILE` (sus claves o su `credential_process`), un token de identidad web (`AWS_ROLE_ARN` y `AWS_WEB_IDENTITY_TOKEN_FILE`), el endpoint de credenciales de contenedor de Amazon ECS y EKS Pod Identity, y por último el servicio de metadatos de instancia de EC2 (IMDSv2). Si ninguna de las tres está definida, OneUptime no lee ningún archivo de configuración de AWS.

### Iniciar sesión con un rol de IAM de tu cuenta de AWS

La configuración de Amazon SES de un proyecto puede iniciar sesión con un rol de IAM de tu propia cuenta de AWS, de modo que no se guarda ninguna clave en OneUptime. OneUptime inicia sesión en el rol con su propia identidad de AWS y un ID externo que solo usa el correo de tu proyecto, y cada sesión dura una hora. Da al rol la política de arriba y una política de confianza que deje entrar a la cuenta de AWS de OneUptime con ese ID externo:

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

En el paso **Amazon SES** de la configuración, elige **Rol de IAM de su cuenta de AWS** como **Tipo de autenticación**. Bajo el **ARN del rol**, **Configurar el rol en AWS** muestra el **ID externo** de tu proyecto y esta política de confianza con la cuenta de OneUptime y tu ID, lista para copiar. Crea el rol con ella, introduce su **ARN del rol** y la **Región**, y luego haz clic en **Enviar correo de prueba** en la fila de la configuración. Al guardar el rol se elimina cualquier clave de acceso guardada antes.

OneUptime comprueba el rol antes de enviar a través de él, y nunca inicia sesión en:

- Un rol cuya política de confianza no exige el ID externo de tu proyecto: cualquier proyecto que conozca su ARN podría enviar correo a través de tu cuenta. Añade la condición `sts:ExternalId` y envía un correo de prueba, que vuelve a comprobar el rol al momento. La comprobación se hace aproximadamente una vez al día, y aparece en el CloudTrail del rol como un `AccessDenied` para `sts:AssumeRole`.
- Un rol de la propia cuenta de AWS de OneUptime, diga lo que diga su política de confianza. Para enviar el correo propio del servidor a través de la cuenta en la que se ejecuta, usa en su lugar [el rol de IAM del servidor](#iniciar-sesión-con-el-rol-de-iam-del-servidor).

El ID externo es propio de tu proyecto y no es un secreto. Los roles de IAM de Cloud Connect usan otro, así que un rol creado para uno nunca lo usa el otro. Un servidor sin identidad de AWS propia, ni clave de acceso de Cloud Connect ni credenciales de AWS, no puede iniciar sesión en ningún rol, y el paso lo indica.

## SendGrid

En SendGrid, abre **Settings > API Keys**, crea una clave con acceso a **Mail Send** y verifica la dirección desde la que envías (Single Sender Verification) o su dominio (Domain Authentication). Introduce la clave como **Clave de API** en el paso **SendGrid**.

## Mailgun

En Mailgun, añade y verifica tu dominio de envío, como `mg.example.com`, y luego crea una clave de envío para él, o usa la clave de API de tu cuenta. En el paso **Mailgun**, introduce la **Clave de API** y el **Dominio**, y elige la **Región** en la que se creó el dominio: `EU` para un dominio de la región de la UE de Mailgun, `US` para los demás. El **Correo del remitente** debe ser una dirección de ese dominio. Un dominio sandbox solo envía a sus destinatarios autorizados.

## Postmark

En Postmark, abre el servidor que envía, luego su pestaña **API Tokens**, y copia el token de API del servidor: un token de cuenta no envía. Introdúcelo como **Token de API del servidor** en el paso **Postmark**. El **Correo del remitente** debe ser una firma de remitente confirmada, o una dirección de un dominio verificado. Hasta que Postmark apruebe tu cuenta, solo envía a direcciones de tu propio dominio.

## Resend

En Resend, añade y verifica tu dominio en **Domains**, y luego crea en **API Keys** una clave de API con acceso de envío. Introdúcela como **Clave de API** en el paso **Resend**, con un **Correo del remitente** de tu dominio verificado. El dominio de prueba propio de Resend solo envía a tu propia dirección.

## Definir el correo del servidor con variables de entorno

Un servidor autoalojado que se despliega desde código puede arrancar enviando correos, sin nada que configurar a mano: define sus ajustes de correo con variables de entorno, desde Terraform o desde lo que despliegue OneUptime. En cuanto `GLOBAL_EMAIL_SERVER_TYPE` está definida, el servidor envía sus propios correos como describen las variables. Los ajustes guardados en el Admin Dashboard en **Ajustes** y luego **Notificaciones > Correos** no se usan, y esa página muestra estos en modo de solo lectura, cada campo con la variable que lo define. Deja `GLOBAL_EMAIL_SERVER_TYPE` vacía para configurar el correo en el Admin Dashboard. Las configuraciones SMTP de los proyectos no se ven afectadas.

| Variable | Valor de Helm | Qué contiene |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`, `sendgrid`, `amazon-ses`, `mailgun`, `postmark` o `resend`. Solo cuando está definida, OneUptime lee las demás variables |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | La dirección de la que sale cada correo |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | El nombre con el que sale cada correo. Obligatorio para `custom-smtp` y `sendgrid` |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (también si está vacía), o `microsoft-graph` para enviar por Microsoft Graph con la aplicación OAuth |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | El servidor de correo, como `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | Su puerto, como `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` para enviar solo por una conexión cifrada con un certificado válido, o `false` (también si está vacía) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (también si está vacía), `oauth` o `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | El buzón con el que se inicia sesión, también para `oauth`. Déjalo vacío junto con la contraseña para enviar sin iniciar sesión |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`, o un Secret indicado en `email.existingSecret.name` | Su contraseña |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (también si está vacía) o `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | El ID de cliente de la aplicación OAuth |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`, o un Secret indicado en `email.existingSecret.name` | Su secreto de cliente; para `jwt-bearer`, su clave privada en formato PEM |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | Su URL de token |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | Su scope |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`, o un Secret indicado en `email.existingSecret.name` | La clave de API de SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (también si está vacía), o `server-iam-role` para iniciar sesión con el rol de IAM del servidor |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | El ID de la clave de acceso |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`, o un Secret indicado en `email.existingSecret.name` | Su clave de acceso secreta |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | La región en la que está verificado tu remitente, como `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`, o un Secret indicado en `email.existingSecret.name` | La clave de API de Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | El dominio de envío, como `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (también si está vacía) o `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`, o un Secret indicado en `email.existingSecret.name` | El token de API del servidor de Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`, o un Secret indicado en `email.existingSecret.name` | La clave de API de Resend |

Solo se usan las variables que lee el tipo de servidor: las `GLOBAL_EMAIL_SMTP_` para `custom-smtp`, y las propias de un proveedor para ese proveedor. El log del servidor y el Admin Dashboard nombran cualquier otra que esté definida, como no usada.

Con Helm, defínelas en `email` dentro de tus values. Para que la contraseña o la clave no quede en los values que Helm guarda con cada release, ponla en un Secret propio e indica ese Secret en `email.existingSecret.name`. El chart la lee de la clave indicada en `email.existingSecret.key` o, si no, de la clave que lleva su nombre: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` o `resendApiKey`.

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

El chart rechaza otros valores de `email` sin `email.serverType`, unos ajustes sin la contraseña o la clave que leen, una contraseña o clave indicada a la vez en los values y en un Secret, y un Secret del que los ajustes no leen nada. Con Terraform, define los mismos valores en un `helm_release`, con la contraseña o la clave como valor sensible.

Con Docker Compose, define los ajustes `GLOBAL_EMAIL_` en `config.env` y después ejecuta `npm run start` para volver a crear los contenedores.

OneUptime lee las variables al arrancar. Si alguna es incorrecta, como un puerto que no es un número o una contraseña que falta, el servidor no envía correos hasta que se corrija; el log del servidor, los ajustes de correo del Admin Dashboard y la lista de comprobación de `/admin/setup` nombran la variable. Las contraseñas y las claves nunca se muestran. Para cambiar los ajustes, cambia las variables y reinicia OneUptime: el Admin Dashboard no los modifica.

## Ver lo que envió el servidor

En un servidor autoalojado, **Ajustes > Notificaciones > Correos** del Admin Dashboard termina con la tarjeta **Registro de correos**. Muestra cada correo que el servidor envió con sus propios ajustes y que no pertenece a ningún proyecto, como un restablecimiento de contraseña, un enlace de inicio de sesión o una invitación, y cada correo que no pudo enviar, también los de un proyecto: a quién fue, cuándo, qué era y qué respondió el servicio de correo.

- Activa **Solo correos fallidos** para ver solo los correos que no salieron.
- El correo de un proyecto que salió está en los registros del propio proyecto, no aquí. Uno enviado por el servidor de correo propio de un proyecto nunca está aquí.
- El registro nunca guarda el mensaje en sí, porque un restablecimiento de contraseña o un enlace de inicio de sesión deja entrar a quien lo tenga. Un enlace en un asunto se guarda como `[link]`.
- Solo los administradores maestros pueden leerlo. Cada correo se guarda 30 días.

## Leer los rebotes y las quejas de spam

Que un servicio de correo acepte un correo no significa que el correo llegue: un buzón eliminado después de que su dueño se marchara lo rebota más tarde, y un suscriptor que ya no quiere los correos de la página de estado marca uno como spam. Apunta el servicio de correo del servidor a OneUptime y este lee ambas cosas:

- La fila del correo en el **Registro de correos** de su proyecto pasa de **Éxito** a **Entregados**, a **Rebotado**, con lo que respondió el servidor de correo del destinatario, o a **Marcado como spam**.
- Una dirección que rebotó se añade a **Direcciones rechazadas por el servidor de correo** en **Ajustes > Notificaciones > Correos**, y sale de ahí en cuanto se le entrega un correo.
- **Estado de OneUptime > Entrega** cuenta cada rebote como un correo que no se entregó, con su código de respuesta SMTP.
- Cuando rebota el correo de un aviso de guardia, el aviso queda anotado como no entregado: la política de guardia puede entonces avisar de inmediato a su siguiente nivel, y una dirección cuyos últimos avisos rebotaron deja de contar como una forma de localizar a la persona. Consulta [Cómo avisan los niveles a las personas](/docs/on-call/escalation-rules#cómo-avisan-los-niveles-a-las-personas).
- La tarjeta **Rebotes y quejas de spam** de **Ajustes > Notificaciones > Correos** muestra las tasas de rebotes y de quejas de las últimas 24 horas. Estado de OneUptime avisa cuando la tasa de quejas supera el 0,1 % o la tasa de rebotes llega al 5 % (al menos cinco rebotes), las tasas a las que Amazon SES revisa una cuenta, y dice que hay que corregirlo al 0,5 % y al 10 %, cuando SES puede pausar la cuenta y falla cada correo.

Solo se lee el servicio de correo propio del servidor. Un correo enviado a través del servidor de correo propio de un proyecto, a través de Microsoft Graph o antes de configurar esto se queda en **Éxito**. Un correo que el servicio de correo no envió, o que dejó de intentar entregar (un buzón lleno, una dirección en su lista de supresión), pasa a **Error**, con el motivo del servicio. Cuenta como no entregado y no como rebote, y su aviso de guardia también queda anotado como no entregado. Mientras el servicio de correo siga intentándolo, nada cambia.

Para configurarlo, copia la dirección del servicio de correo de **URL de eventos** en la tarjeta, como `https://oneuptime.example.com/api/notification/email/events/sendgrid`, y después:

| Servicio de correo | En el servicio de correo | Guardar en **Editar eventos de correo** |
| --- | --- | --- |
| Amazon SES | Crea un tema de SNS y envíale las notificaciones de rebotes, quejas y entregas de la identidad o del conjunto de configuración. En un conjunto de configuración, elige también **Rejects**. Guarda primero aquí su ARN y después suscribe la dirección al tema por HTTPS: OneUptime confirma la suscripción. | El ARN del tema, en **ARN de temas de Amazon SNS**. |
| SendGrid | **Settings > Mail Settings > Event Webhook**: la dirección como Post URL, con Delivered, Bounced, Dropped y Spam Reports, y **Signed Event Webhook Requests** activado. | La **Verification Key** que muestra SendGrid. |
| Mailgun | **Sending > Webhooks**: la dirección para Delivered Messages, Permanent Failure y Spam Complaints. | La **HTTP webhook signing key**. |
| Postmark | Los **Webhooks** del servidor: la dirección con un nombre de usuario y una contraseña propios dentro, como `https://name:password@oneuptime.example.com/...`, para Delivery, Bounce y Spam Complaint. | El mismo nombre de usuario y la misma contraseña. |
| Resend | **Webhooks**: la dirección, para `email.delivered`, `email.bounced`, `email.suppressed`, `email.failed` y `email.complained`. | El **Signing Secret** del webhook, que empieza por `whsec_`. |

Se rechaza un evento que no está firmado con lo que guardaste, y también todos los eventos de un servicio de correo sin nada guardado: el registro del servidor dice por qué, una vez por minuto. La clave de firma de Mailgun, el secreto de firma de Resend y la contraseña de Postmark se guardan cifrados. La clave de verificación de SendGrid es una clave pública, y el ARN de un tema no es un secreto.

## Recibir un aviso cuando el correo o las sondas se detienen

Cuando el correo del servidor deja de funcionar, ninguna sonda global informa, una sonda global se retrasa (sus monitores se comprueban, o sus dispositivos de red se sondean, con menos frecuencia de la configurada) o las réplicas de App dejan de dar a las sondas su trabajo (rechazan la mayoría de sus solicitudes de trabajo durante minutos), OneUptime avisa a los administradores maestros, y una vez más cuando todo vuelve a estar bien. Un servidor cuyas sondas son todas personalizadas también recibe el aviso de las réplicas de App. Elige dónde en la tarjeta **Avisos de caídas**, en **Estado de OneUptime** del Admin Dashboard:

- **Push a los dispositivos de los administradores maestros** envía una notificación push a cada dispositivo en el que un administrador maestro inició sesión en la app de OneUptime. Está activado hasta que lo desactives.
- **Enviar SMS a este número** envía un SMS con los ajustes de SMS del propio servidor.
- El **Correo de notificación admin** recibe los avisos de todo salvo del propio correo.
- Cuando ninguno de estos acepta un mensaje, como en un servidor nuevo cuyo push aún no llega a ningún dispositivo, lo recibe la dirección de correo propia de cada administrador maestro, salvo que trate del correo.

Un mensaje nunca pasa por el canal que se detuvo, así que un mensaje sobre el correo nunca va por correo, y nunca por un canal por el que el servidor no puede enviar en ese momento. Que algo vuelve a funcionar se avisa en la siguiente comprobación de OneUptime, en menos de 5 minutos. Cualquier otro cambio espera hasta que pase una hora desde el último mensaje sobre lo mismo, y algo que sigue sin funcionar se avisa una vez al día, con cuánto tiempo lleva así. A los miembros de un proyecto solo se les avisa cuando su proyecto está añadido en **Destinos de alertas**, más abajo.

Un aviso sobre las réplicas de App las nombra, dice desde hace cuánto rechazan el trabajo de las sondas y a cuántas sondas. Solo se avisa de que vuelven a repartir el trabajo cuando ninguna ha rechazado durante media hora, así que una réplica que se detiene y arranca una y otra vez se avisa una sola vez. Estado de OneUptime en el Panel de administración las muestra en **Reparto de trabajo a las sondas**, con cuándo empezó, en tu zona horaria y con tu formato de hora.

También se avisa cuando un [canal de notificación personalizado](/docs/self-hosted/custom-notification-channels#cuando-un-canal-deja-de-entregar) activado deja de entregar avisos, también al **Correo de notificación admin**, y otra vez cuando los canales vuelven a entregar. El mensaje nombra el canal y el motivo, como HTTP 503, nunca su URL.

OneUptime también les avisa, de la misma manera, cuando un Runner global deja de enviar latidos. El mensaje nombra el que se quedó sin conexión, o dice cuántos lo hicieron, y si los pasos de runbook siguen ejecutándose en otro Runner global. Un Runner global cuenta como sin conexión cuando lleva 5 minutos sin enviar latidos, nunca por los minutos en los que el propio OneUptime estuvo caído, y como de vuelta cuando vuelve a enviarlos, como pronto 6 minutos después de quedarse sin conexión, así que de uno que se detiene y arranca una y otra vez se avisa una sola vez. Consulta [Cuando un Runner global deja de enviar latidos](/docs/runbooks/agents#cuando-un-runner-global-deja-de-enviar-latidos).

OneUptime también les avisa, de la misma manera, cuando una sonda global deja de informar mientras otra sigue informando, y otra vez cuando todas vuelven a informar. El mensaje nombra la sonda, dice cuánto tiempo lleva sin informar y cuántos de sus monitores no comprueba ninguna otra sonda. Una sonda global cuenta como detenida en cuanto lleva 3 minutos sin informar, nunca por los minutos en que el propio OneUptime estuvo caído, y cada una se nombra una vez cuando se detiene, y después una vez al día mientras siga detenida. De una que ningún monitor usa y que se detuvo hace más de 30 días no se avisa en absoluto. Estado de OneUptime, en el Admin Dashboard, nombra cada una, con cuándo informó por última vez, en tu zona horaria y en tu formato de hora. Consulta [Diagnosticar una sonda desconectada](/docs/probe/custom-probe#diagnosticar-una-sonda-desconectada).

También se avisa cuando dejan de salir los SMS, las llamadas, las notificaciones push, WhatsApp y Telegram del propio servidor, nunca a través del que se detuvo. Un mensaje sobre SMS o llamadas da el código de error de Twilio y lo que significa.

También se avisa cuando la app de Slack o la aplicación de Microsoft Teams del propio servidor deja de funcionar para todos los proyectos, por ejemplo cuando Slack rechaza el ID de cliente o el secreto de la app de Slack, o cuando venció el secreto de cliente de la aplicación de Microsoft Teams. Solo se avisa de una app que funcionó antes: una sin configurar, configurada solo en parte o que nunca funcionó sigue siendo un hallazgo en Estado de OneUptime. El mensaje dice qué detuvo la app, nunca un secreto, y otro dice cuándo vuelve a funcionar. Consulta [Cuando Estado de OneUptime dice que la app de Slack no funciona](/docs/self-hosted/slack-integration#cuando-estado-de-oneuptime-dice-que-la-app-de-slack-no-funciona) y [Cuando Estado de OneUptime dice que la aplicación de Microsoft Teams no funciona](/docs/self-hosted/microsoft-teams-integration#cuando-estado-de-oneuptime-dice-que-la-aplicación-de-microsoft-teams-no-funciona).

También se avisa de una copia de seguridad que falla, o de que no se haya hecho ninguna en una semana, como lo dice **Configuración del servidor** en el Admin Dashboard, y de cualquier otra cosa que Estado de OneUptime encuentre por arreglar: cuando la han visto dos comprobaciones, una vez al día mientras siga y cuando se arregla, con cuánto duró. Cuando las copias de seguridad programadas de la Edición Enterprise se detienen, el mensaje dice por qué, y si un administrador maestro las desactivó, se envía una sola vez, no cada día. Lo que un correo de capacidad ya contó a todos los administradores maestros no se les vuelve a enviar por correo.

Debajo de sus opciones, la tarjeta enumera todo lo que avisa, cuándo lo hizo por última vez y adónde va su siguiente mensaje. Dice a cuántos dispositivos llega el push, y advierte cuando nadie se enteraría de que el correo se detuvo. **Enviar prueba** envía una prueba por cada vía elegida, y dice qué hizo cada una.

Cuando se detiene el propio OneUptime, o su PostgreSQL, no sale ningún aviso de caída. Para enterarte, [haz que envíe un latido](/docs/self-hosted/monitor-oneuptime#antes-de-empezar) a otro OneUptime o a OneUptime Cloud.

### Un resumen semanal

Los lunes por la mañana, entre las 08:00 y las 09:00 en la hora del servidor, cada administrador maestro y el **Correo de notificación admin** reciben un correo que resume la semana de Estado de OneUptime:

- la puntuación de estado de cada día: la proporción de sus comprobaciones sin nada que arreglar;
- lo que sigue abierto, y lo que se abrió y se resolvió en la semana, lo que hay que arreglar primero y después lo que más tiempo lleva: cinco de ellos, cada uno con un enlace a la página donde se arregla, y un enlace a Estado de OneUptime para el resto;
- lo que se agota en 30 días a su ritmo, como un disco de ClickHouse o la memoria de Valkey;
- una versión más reciente de OneUptime, cuando ha salido.

Solo se envía cuando hay algo que contar: una semana sin nada abierto, nada que se abriera o se resolviera y nada que se agote no envía nada. Para detenerlo, desactiva **Resumen semanal de estado** en la tarjeta **Avisos de caídas**. Hasta que un administrador maestro lo elija, está activado en un servidor autoalojado y desactivado en OneUptime Cloud.

### Enviarlos también a otro lugar

En **Destinos de alertas**, debajo de la tarjeta **Avisos de caídas**, añade hasta 10 lugares a los que también va cada aviso de caída, para que quienes cuidan de OneUptime se enteren donde ya trabajan:

- **Webhook**: cada evento se publica como JSON en la URL, firmado con un secreto compartido. Consulta [Los eventos de un webhook](#los-eventos-de-un-webhook).
- **Slack** y **Microsoft Teams**: el webhook entrante de un canal, o la URL de un flujo de trabajo de Teams que publique en uno. El mensaje dice lo mismo que el correo, con enlaces a Estado de OneUptime y a la guía.
- **PagerDuty**: la clave de integración de Events API v2 de un servicio, en la región US o EU. Cada cosa abre un incidente, que se resuelve cuando termina.
- **Opsgenie**: la clave de la integración de API de un equipo, en la región US o EU. Cada cosa abre una alerta, que se cierra cuando termina.
- **Otro OneUptime o OneUptime Cloud**: su URL y una clave de API del proyecto en el que abrir alertas.
- **Un proyecto de este servidor**.

Un destino recibe lo que hay que arreglar, y cuándo ha terminado. La advertencia de que un límite está cerca, como un disco lleno al 80 %, va solo a los administradores maestros, por correo.

Es preferible otro OneUptime o OneUptime Cloud a un proyecto de este servidor. Cuando este servidor está caído, también lo está un proyecto en él, que avisa a sus guardias a través del correo, los SMS, las llamadas y las notificaciones push de este mismo servidor. Por eso, a un proyecto de este servidor nunca se le envía un mensaje sobre lo que le impediría avisar: el correo, los SMS, las llamadas, las notificaciones push, WhatsApp, Telegram, la aplicación de Microsoft Teams, los canales de notificación personalizados, el trabajo en segundo plano, Valkey o las conexiones de PostgreSQL de este servidor.

Un proyecto de OneUptime recibe una alerta por cada cosa, con la gravedad de alerta más alta del proyecto que no esté archivada, etiquetada `oneuptime-server`, para que las reglas de guardia de alertas del proyecto puedan avisar a quien nombren para esa etiqueta. Indica el ID de una política de guardia para avisar también a esa política. La alerta se resuelve cuando la cosa termina. Si alguien la resuelve antes, el siguiente recordatorio, como mucho un día después, abre otra. La clave de API de un proyecto de otro OneUptime necesita los permisos **Miembro del proyecto** y **Create Label**, el segundo para crear la etiqueta.

Un destino que no acepta un mensaje no impide que los demás lo reciban. Cuando un destino lo aceptó, el correo propio de los administradores maestros no lo recibe. Una resolución que un destino no acepta se vuelve a enviar 5 minutos después. **Enviar prueba** en la fila de un destino le envía una prueba, que se resuelve al instante donde abre un incidente o una alerta, y dice si llegó y, si no, qué respondió el receptor. También dice cuándo una alerta tuvo que abrirse sin su etiqueta o sin su política de guardia, porque está archivada o ya no existe. Una alerta así puede no avisar a nadie, por lo que el correo propio de los administradores maestros recibe también el mensaje.

Cuando eliminas o desactivas algo que falla, como una sonda global, la cosa también termina: cada destino resuelve lo que tiene abierto sobre ella y dice por qué. A nadie se le dice que vuelve a funcionar.

#### Los eventos de un webhook

Cada evento es un `POST` de JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` es `opened`, `reminder` (una vez al día mientras dura la cosa), `cleared` o `test`.
- `findingKey` nombra la cosa: un hallazgo de Estado de OneUptime, u `outage:` y lo que se detuvo, como `outage:email`.
- `level` es `fix` o `warn`. `fix` dice qué hacer, y está vacío cuando lo dice `words`.
- `adminUrl` abre la página donde se arregla la cosa, o Estado de OneUptime. `guideUrl` abre su guía, o es `null`.
- La cabecera `X-OneUptime-Event` también nombra el evento, como `server-alert.opened`.
- La cabecera `X-OneUptime-Signature` es `sha256=` y el HMAC-SHA256 del cuerpo, en hexadecimal, con el secreto compartido como clave. Compruébala con el cuerpo tal como llegó antes de actuar sobre el evento:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Responde con un 2xx en cuanto tengas el evento. A un receptor que responde 429 o un 5xx se le vuelve a enviar, como máximo dos veces, después de 1 segundo y luego de 2, o después de su `Retry-After` cuando lo da, hasta 5 segundos.

## Solución de problemas

Un correo de prueba que no sale dice por qué. Para cualquier otro correo, abre la pestaña **Correo electrónico** de **Ajustes del proyecto > Notificaciones > Registros de notificación** y selecciona **Ver mensaje de estado** en su fila.

:::details "Amazon SES needs a verified identity in …"
El **Correo del remitente**, o su dominio, no está verificado en la región indicada en la configuración, o la cuenta está en el sandbox de SES y el destinatario no está verificado. Verifícalo en esa región, o solicita acceso de producción.
:::

:::details "Amazon SES does not recognize the access key" o "did not accept the request's signature"
Comprueba el **ID de clave de acceso**, que la clave está activa en IAM y que la **Clave de acceso secreta** es la que se creó con ella. Una firma también se rechaza cuando el reloj del servidor no está en hora.
:::

:::details "The access key may not send with Amazon SES"
La política del usuario de IAM no permite `ses:SendEmail` sobre tu identidad. Añade la política de arriba.
:::

:::details "This server has no AWS credentials"
El servidor inicia sesión con su rol de IAM, pero AWS no le da credenciales. Ejecútalo con el rol, como muestra [Iniciar sesión con el rol de IAM del servidor](#iniciar-sesión-con-el-rol-de-iam-del-servidor), y luego reinicia los pods o tareas de OneUptime: un pod recibe los ajustes de su rol al arrancar. En Docker en Amazon EC2, el mensaje también indica cuándo el límite de saltos de los metadatos de la instancia es demasiado bajo.
:::

:::details "This server's IAM role may not send with Amazon SES" o "did not let this server assume the role"
La política del rol no permite `ses:SendEmail` sobre tu identidad: añade la política de arriba. O bien, en Amazon EKS, la política de confianza del rol no permite `sts:AssumeRoleWithWebIdentity` para el proveedor OIDC de tu clúster y la cuenta de servicio de OneUptime.
:::

:::details "This role lets OneUptime sign in without this config's external ID" o "This role is in this OneUptime's own AWS account"
OneUptime no envía a través del rol, como explica [Iniciar sesión con un rol de IAM de tu cuenta de AWS](#iniciar-sesión-con-un-rol-de-iam-de-tu-cuenta-de-aws). Añade a la política de confianza del rol la condición `sts:ExternalId` que muestra **Configurar el rol en AWS** en la configuración, o crea el rol en tu propia cuenta de AWS, y luego envía un correo de prueba.
:::

:::details "Mailgun has no domain … in its US region"
El dominio no está en la región a la que envía la configuración. Comprueba el **Dominio**, y establece la **Región** en `EU` si el dominio se creó allí.
:::

:::details "is not a confirmed sender signature in Postmark" o "is not a verified domain in Resend"
Confirma el **Correo del remitente** como remitente, o verifica su dominio, en el panel del proveedor.
:::

:::details "did not accept the API key" o "did not accept the server API token"
Comprueba la clave de la configuración: la de SendGrid necesita acceso a Mail Send, la clave de envío de Mailgun solo funciona para su propio dominio, Postmark necesita el token del servidor, y la de Resend necesita acceso de envío.
:::

## Próximos pasos

:::cards
- [SMTP](/docs/emails/smtp): Enviar en su lugar a través de tu propio servidor de correo o de Microsoft 365.
- [Suscriptores y anuncios](/docs/status-pages/subscribers): Enviar el correo a los suscriptores de una página de estado con una configuración SMTP del proyecto.
:::
