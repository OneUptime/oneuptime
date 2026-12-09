# Integración con WhatsApp

Conecta tu cuenta de [Meta WhatsApp Business Platform](https://business.facebook.com/) a tu servidor OneUptime autoalojado para que los responsables de guardia reciban alertas, incidentes y códigos de verificación por WhatsApp. Enviar alertas solo requiere dos credenciales — un **Access Token** permanente y tu **Phone Number ID** numérico — y funciona por HTTPS saliente sin puertos entrantes.

:::cards
- [Conectar Meta WhatsApp](#conectar-meta-whatsapp): Crea un token de System User y verifica tus credenciales en un solo paso.
- [Aprobar plantillas de mensajes](#aprobar-plantillas-de-mensajes): Empieza por las dos plantillas esenciales y comprueba el estado de aprobación en vivo.
- [Enviar un mensaje de prueba](#enviar-un-mensaje-de-prueba): Confirma la entrega con `oneuptime_test_notification`.
- [Activar WhatsApp en los proyectos](#activar-whatsapp-en-los-proyectos): Activa WhatsApp por proyecto para que el equipo verifique sus números.
- [Webhooks de estado de entrega (opcional)](#webhooks-de-estado-de-entrega-opcional): Registra confirmaciones Delivered, Read y Failed desde Meta.
- [Solución de problemas](#solución-de-problemas): Errores frecuentes de Meta WhatsApp y cómo resolverlos.
:::

## Cómo funciona

```mermaid title="Envío de alertas y actualizaciones opcionales de entrega por Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"HTTPS saliente<br/>(mensaje de plantilla)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp del responsable"]
    meta -.->|"Webhook firmado opcional<br/>(Delivered / Read / Failed)"| oneuptime
```

Cada alerta y código de verificación saliente se envía por HTTPS saliente desde OneUptime a `graph.facebook.com`. Meta exige que todo mensaje iniciado por la empresa use una plantilla aprobada. Los webhooks de estado de entrega son opcionales: sin ellos, las alertas se envían con normalidad, y al añadirlos OneUptime registra `Delivered`, `Read` y `Failed` en los registros de WhatsApp y en las líneas de tiempo de guardia.

## Conectar Meta WhatsApp

:::steps
### Crear un token de System User en Meta Business Manager

Inicia sesión en [Meta Business Manager](https://business.facebook.com/), abre **Business Settings → Accounts → WhatsApp Accounts** y selecciona la cuenta propietaria de tu número remitente aprobado. En **Business Settings → Users → System Users**, crea un usuario del sistema con rol **Admin**, asígnalo a esa cuenta de WhatsApp Business y genera un token permanente con los permisos `whatsapp_business_messaging` y `whatsapp_business_management`.

### Copiar tu Access Token y Phone Number ID

Copia el **Access Token** permanente y el **Phone Number ID** numérico de tu número remitente desde Meta WhatsApp Manager. Asegúrate de copiar el **Phone Number ID** numérico, no el número de teléfono con formato.

### Conectar en el Panel de Administración

En el Panel de Administración, abre **Ajustes → WhatsApp**, pega **Access Token** y **Phone Number ID**, y haz clic en **Connect WhatsApp**.

OneUptime verifica ambas credenciales en vivo contra Meta Graph API antes de guardarlas. Si tu servidor no puede llegar a `graph.facebook.com` al guardar, haz clic en **Save credentials without verifying** debajo de **Connect WhatsApp**.
:::

## Aprobar plantillas de mensajes

Meta bloquea cualquier mensaje de plantilla de WhatsApp hasta que exista una plantilla aprobada con el nombre exacto, idioma (`en`) y marcadores de variables en [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Empieza con estas dos plantillas esenciales:

| Nombre de plantilla | Categoría | Uso |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** en **Panel de Administración → Ajustes → WhatsApp** |
| `oneuptime_verification_code` | Authentication | Códigos de verificación de 6 dígitos cuando los usuarios añaden su número de WhatsApp |

En **Panel de Administración → Ajustes → WhatsApp**, ambas plantillas esenciales aparecen en la tarjeta **Message Templates** con botones para copiar el nombre y el cuerpo en un clic. Haz clic en **Browse All Templates** para buscar y copiar todas las plantillas de guardia y propietarios.

### Comprobar el estado de aprobación en vivo

Despliega **More settings**, haz clic en **Edit Meta IDs** y guarda tu **Business Account ID** numérico (WABA ID) de **Business Settings → Business Info** (o **Business Settings → WhatsApp Accounts → Settings**). Luego haz clic en **Check Approval Status** en **Message Templates** para consultar Approved, Pending, Missing y Rejected directamente desde Meta Graph API.

## Enviar un mensaje de prueba

:::steps
### Confirmar que la plantilla de prueba está aprobada

Comprueba que `oneuptime_test_notification` está aprobada en Meta WhatsApp Manager.

### Enviar la prueba

En **Send Test Message**, introduce un número destinatario en formato internacional E.164 completo (por ejemplo, `+11234567890`) y haz clic en **Send Test Message**. Confirma que el mensaje llega a WhatsApp.
:::

## Activar WhatsApp en los proyectos

:::steps
### Activar WhatsApp en cada proyecto

WhatsApp empieza desactivado en cada proyecto nuevo. Un Propietario del proyecto, un **Billing Admin** o alguien con **Manage Billing** activa **WhatsApp** en **Ajustes del proyecto → Notificaciones → Canales de notificación**. Un Administrador del proyecto no puede cambiar este interruptor.

### Los responsables añaden y verifican sus números

Los miembros del equipo abren **Ajustes de usuario → Métodos de notificación → WhatsApp**, hacen clic en **Add WhatsApp Number** e introducen el código de 6 dígitos enviado mediante `oneuptime_verification_code`.

### Elegir eventos y reglas de guardia

Al verificar un número se crean reglas de guardia predeterminadas al instante. Los responsables pueden elegir qué avisos llegan por WhatsApp en **Ajustes de usuario → Ajustes de notificación** y ajustar su escalado en **Ajustes de usuario → Cómo contactarme**.
:::

## Webhooks de estado de entrega (opcional)

Las alertas y los códigos de verificación funcionan sin webhooks. Si tu servidor es accesible por HTTPS público y quieres que Meta informe los estados `Delivered`, `Read` y `Failed` a OneUptime:

:::steps
### Generar un Verify Token y guardar tu App Secret

En **Panel de Administración → Ajustes → WhatsApp**, despliega **More settings** al final de la página. Haz clic en **Generate Verify Token** para que OneUptime cree y guarde un **Webhook Verify Token** seguro. Luego abre [Meta for Developers](https://developers.facebook.com/apps/), copia tu **App Secret** desde **Settings → Basic** y guárdalo mediante **Edit Webhook Settings**.

### Suscribirse en Meta for Developers

En tu app de Meta, abre **WhatsApp → Configuration → Webhooks** y haz clic en **Configure**. Pega **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) y tu **Webhook Verify Token**, envía para verificar y suscríbete al campo `messages`.
:::

OneUptime comprueba la cabecera `X-Hub-Signature-256` en cada solicitud entrante `POST /api/notification/whatsapp/webhook` usando tu **App Secret** y rechaza solicitudes sin firmar o no válidas. Consulta [Detrás de una VPN o cortafuegos](/docs/self-hosted/behind-a-firewall#whatsapp) para notas de cortafuegos.

## Solución de problemas

:::details «Meta rejected this access token» o errores de token caducado
Los tokens temporales de la página API Setup de Meta caducan a las 24 horas. Genera un token permanente para un System User **Admin** en Meta Business Manager con permisos `whatsapp_business_messaging` y `whatsapp_business_management`, y haz clic en **Edit Credentials** para actualizarlo.
:::

:::details «Template name does not exist in the translation» al enviar una prueba
Crea `oneuptime_test_notification` (idioma `en`) en Meta WhatsApp Manager y espera la aprobación de Meta. Guarda tu **Business Account ID** y haz clic en **Check Approval Status** para confirmar que Meta la marca como **Approved**.
:::

:::details Los miembros del equipo no pueden añadir un número de WhatsApp en un proyecto
WhatsApp comienza desactivado en cada proyecto. Pide a un Propietario del proyecto, un **Billing Admin** o alguien con **Manage Billing** que active **WhatsApp** en **Ajustes del proyecto → Notificaciones → Canales de notificación**.
:::

:::details Los estados de entrega se quedan en «Sent» en lugar de «Delivered» o «Read»
Despliega **More settings** en **Panel de Administración → Ajustes → WhatsApp** y confirma que tanto **Webhook Verify Token** como **App Secret** están configurados, que tu servidor es accesible por HTTPS público en `/api/notification/whatsapp/webhook` y que tu app de Meta está suscrita al campo de webhook `messages`.
:::

## Siguientes pasos

:::cards
- [Métodos de notificación](/docs/notifications/notification-methods): Cómo añaden y verifican los responsables sus números de WhatsApp.
- [Detrás de una VPN o cortafuegos](/docs/self-hosted/behind-a-firewall#whatsapp): Mantén OneUptime fuera de internet público mientras envías alertas por WhatsApp.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Mide las tasas de entrega y errores de WhatsApp.
- [Integración con Telegram](/docs/self-hosted/telegram-integration): Conecta un bot de Telegram junto a WhatsApp.
:::
