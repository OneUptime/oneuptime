# Proveedores de SMS y llamadas

OneUptime es compatible con 13 proveedores nativos de SMS y llamadas de voz en plataformas CPaaS de nube pública, hiperescaladores e infraestructura local en entornos aislados. Puedes configurar un proveedor distinto para SMS y para llamadas de voz tanto a nivel global del servidor como por proyecto.

:::cards
- [Proveedores compatibles](#proveedores-compatibles): Comparar canales, DTMF interactivo, políticas de llamadas entrantes y compatibilidad con entornos aislados.
- [Enrutamiento combinado](#enrutamiento-combinado): Combinar cualquier proveedor de SMS con cualquier proveedor de voz a nivel global o por proyecto.
- [Configurar en el panel](#configurar-en-el-panel): Establecer valores predeterminados del servidor o credenciales de proveedor por proyecto.
- [Anulaciones por entorno y Helm](#anulaciones-por-entorno-y-helm): Gestionar el enrutamiento de proveedores como código con Docker Compose o Helm.
- [SMS y llamadas en entornos aislados](/docs/self-hosted/air-gapped-sms-and-calls): Ejecutar alertas sin acceso a Internet mediante SMPP, SNPP, módems celulares o SIP.
:::

## Enrutamiento combinado

La entrega de SMS y la de llamadas de voz se resuelven de forma independiente en cada alerta, aviso de guardia, verificación telefónica y notificación de página de estado. Por ejemplo, una implementación puede enviar SMS a través de un SMSC SMPP interno o Amazon SNS mientras realiza llamadas de voz interactivas mediante Telnyx, AWS End User Messaging o el SIP Voice Gateway sin conexión.

```mermaid title="Enrutamiento independiente de proveedores SMS y de voz"
flowchart TB
    Alert["Notificación OneUptime"]
    SmsPath["Canal SMS"]
    CallPath["Canal de llamadas"]
    SmsProv["Proveedor SMS<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Proveedor de voz<br/>Twilio, Telnyx<br/>Pasarela SIP"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Orden de resolución para cada canal:

1. Anulación de proyecto configurada en **Ajustes del proyecto > Notificaciones > Canales de notificación** que coincida con el canal (**Llamadas y SMS**, **Solo SMS** o **Solo llamadas**).
2. Anulación global por entorno (`GLOBAL_SMS_PROVIDER` o `GLOBAL_CALL_PROVIDER`).
3. Configuración global del servidor guardada en **Admin Dashboard > Ajustes > Llamadas y SMS**.

## Proveedores compatibles

| Proveedor | SMS | Llamadas de voz | DTMF interactivo | Llamadas entrantes | Listo para entornos aislados |
| --- | --- | --- | --- | --- | --- |
| Twilio | Sí | Sí | Sí | Sí | No |
| AWS End User Messaging | Sí | Sí | No | No | GovCloud / VPC |
| Amazon SNS | Sí | No | No | No | GovCloud / VPC |
| Telnyx | Sí | Sí | Sí | Sí | No |
| Vonage | Sí | Sí | Sí | Sí | No |
| Plivo | Sí | Sí | Sí | Sí | No |
| Azure Communication Services | Sí | Sí | Sí | No | Azure Gov |
| Sinch | Sí | Sí | Sí | No | Regional EU/US/AU/BR/CA |
| Plantilla HTTP (SMSEagle / Teltonika / Personalizado) | Sí | Sí | Personalizado | No | Sí |
| SMPP v3.4 nativo | Sí | No | No | No | Sí |
| SNPP nativo (RFC 1861) | Sí | No | No | No | Sí |
| SIP Voice Gateway | No | Sí | Sí | Sí | Sí |
| Pasarela personalizada de SMS y llamadas | Sí | Sí | Mediante URL de acción | No | Sí |

## Configurar en el panel

:::steps
### Abrir los ajustes globales
En el Admin Dashboard, abre **Ajustes > Llamadas y SMS**.

### Elegir el proveedor de SMS
Selecciona la tarjeta **Proveedor de SMS**, elige tu proveedor, introduce sus datos de conexión y credenciales, y haz clic en **Guardar**. Los campos secretos se cifran en reposo y nunca se devuelven en las respuestas de la API.

### Elegir el proveedor de llamadas de voz
Selecciona la tarjeta **Proveedor de llamadas**, elige el mismo proveedor u otro proveedor de voz, introduce sus credenciales y haz clic en **Guardar**.

### Probar la entrega
Usa **Enviar SMS de prueba** y **Hacer llamada de prueba** en la página para confirmar la entrega de extremo a extremo antes de enrutar programaciones de guardia de producción.
:::

### Anulaciones por proyecto

Los proyectos pueden aportar sus propias credenciales de proveedor de SMS o voz sin afectar a otros proyectos del mismo servidor. Abre **Ajustes del proyecto > Notificaciones > Canales de notificación**, añade una configuración de proveedor y asigna **Usar para** a **Solo SMS**, **Solo llamadas** o **Llamadas y SMS**. Una credencial guardada solo se envía a la dirección para la que se introdujo: al cambiar la dirección, se vuelve a pedir.

## Anulaciones por entorno y Helm

Para despliegues con GitOps, Terraform o Kubernetes que almacenan las credenciales en Secrets en lugar de PostgreSQL, configura `GLOBAL_SMS_PROVIDER` y `GLOBAL_CALL_PROVIDER` de forma independiente. Mientras una de ellas esté definida, el Admin Dashboard muestra el proveedor que indica y lo que esté mal en su configuración. No se cambia allí: cambia la variable y reinicia OneUptime.

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

Valores válidos de `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` y `sinch`.

Valores válidos de `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` y `sip-voice-gateway`.

> [!NOTE]
> En el chart de Helm, los valores en línea `smsProvider.secretsJson` y `callProvider.secretsJson` se almacenan en el Secret `<release>-integrations` y se inyectan mediante `secretKeyRef` en lugar de como variables de entorno sin formato en el pod. En clústeres de producción, pasa un Secret gestionado externamente con `existingSecret.name`.

### Autenticación con OAuth 2.0 e intercambio de tokens para las plantillas HTTP

Para las pasarelas REST de SMS y voz soberanas o reguladas que exigen tokens de corta duración (como `client_credentials` de OAuth 2.0 en **Keycloak** o los tokens de inicio de sesión de **Wazo `wazo-auth`**), configura `tokenAuthMode` (`oauth2-client-credentials` o `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` y `tokenHeaderName` en **Avanzado**, en el proveedor **Plantilla HTTP**. Consulta [SMS y llamadas en entornos aislados](/docs/self-hosted/air-gapped-sms-and-calls#autenticación-con-oauth2-e-intercambio-de-tokens-plantilla-http) para ver ejemplos completos en JSON.

## Callbacks de entrega

Los proveedores en la nube y locales informan de forma asíncrona sobre el estado de entrega y las pulsaciones interactivas del teclado a OneUptime mediante endpoints webhook firmados:

| Proveedor | Ruta de callback de SMS | Ruta de callback de voz |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Configurado mediante Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | No aplicable | `/notification/call/sip-status-callback/<id>/<token>` |

Para **AWS End User Messaging / SNS** y **Azure Communication Services**, OneUptime genera automáticamente el secreto de los informes de entrega (`<token>`) cuando guardas el proveedor (o puedes definir un **Secreto de informes de entrega** propio en **Avanzado**). Abre los ajustes del proveedor guardado para copiar la URL de callback ya completa, o pasa `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) en `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

El Admin Dashboard lee estos informes del proveedor propio del servidor. Cuando cinco SMS en una hora, a tres o más números, no se entregan aunque el proveedor los haya aceptado, dice que los SMS fallan, hasta que se entrega uno desde el mismo número. Las llamadas que no se pudieron conectar cuentan igual. Con Twilio también cuenta el código de error: consulta [Prueba la entrega y los callbacks por separado](/docs/self-hosted/twilio-integration#4-prueba-la-entrega-y-los-callbacks-por-separado).

## Próximos pasos

:::cards
- [SMS y llamadas en entornos aislados](/docs/self-hosted/air-gapped-sms-and-calls): Desplegar SMS, buscapersonas y llamadas de voz SIP locales sin acceso a Internet.
- [Integración de Twilio](/docs/self-hosted/twilio-integration): Configurar cuentas de Twilio, voces y números de teléfono.
- [Pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway): Conectar una pasarela webhook JSON personalizada.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Supervisar la latencia de entrega y las tasas de éxito por proveedor.
:::
