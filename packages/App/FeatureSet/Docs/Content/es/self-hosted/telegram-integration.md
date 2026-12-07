# Integración con Telegram

Conecta un bot de [Telegram](https://telegram.org) a tu servidor autoalojado de OneUptime para que el equipo de guardia reciba alertas, incidentes y actualizaciones directamente en Telegram. La configuración lleva alrededor de un minuto con [@BotFather](https://t.me/BotFather) y funciona de inmediato detrás de una VPN o un cortafuegos, sin puerto entrante y sin comandos `curl`.

:::cards
- [Conecta tu bot](#conecta-tu-bot): Crea un bot con `@BotFather` y conéctalo en un solo paso.
- [Envía un mensaje de prueba](#envía-un-mensaje-de-prueba): Confirma que tu bot puede entregar mensajes a un chat de Telegram.
- [Activa Telegram en los proyectos](#activa-telegram-en-los-proyectos): Activa Telegram por proyecto y vincula las cuentas del equipo.
- [Sondeo vs. webhook](#sondeo-vs-webhook): Cómo recibe OneUptime los mensajes de verificación `/start`.
- [Solución de problemas](#solución-de-problemas): Errores frecuentes de Telegram y cómo resolverlos.
:::

## Cómo funciona

```mermaid title="Vinculación y avisos mediante tu bot de Telegram"
flowchart TB
    responder["Guardia envía<br/>código /start"] --> telegram["API de bots de Telegram"]
    telegram -->|"Sondeo o webhook"| oneuptime["OneUptime"]
    oneuptime -->|"HTTPS saliente"| alert["Alerta en el chat<br/>del responsable"]
```

El envío de alertas utiliza siempre HTTPS saliente desde OneUptime hacia `api.telegram.org`. Para vincular una cuenta personal de Telegram, cada persona envía `/start <code>` a tu bot para que OneUptime capture su ID de chat. De forma predeterminada, OneUptime consulta a Telegram por esos mensajes mediante HTTPS saliente (**Poll Telegram for Messages**), por lo que nada tiene que llegar a tu servidor desde Internet.

## Conecta tu bot

:::steps
### Crea un bot en Telegram

Abre Telegram, inicia un chat con [@BotFather](https://t.me/BotFather) y envía `/newbot`. Sigue las indicaciones para elegir un nombre visible y un nombre de usuario acabado en `bot` (por ejemplo, `OneUptimeAlertsBot`). Copia el token que devuelve BotFather, como `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Pega el token en OneUptime

En el Panel de administración, ve a **Ajustes → Telegram**, pega el token en **Bot Token** y haz clic en **Connect Bot**.

OneUptime verifica el token con Telegram, rellena automáticamente el nombre de usuario de tu bot y activa **Poll Telegram for Messages**.
:::

Si tu servidor no puede alcanzar `api.telegram.org` mientras guardas los ajustes, haz clic en **Enter bot username manually** debajo del campo del token para guardar **Bot Token** y **Bot Username** directamente.

## Envía un mensaje de prueba

:::steps
### Inicia un chat con tu bot

Abre tu bot en Telegram (haz clic en el enlace `@username` en la parte superior de la tarjeta **Telegram Bot**) y envía `/start`. Telegram solo permite que un bot envíe mensajes a una persona después de que esta haya iniciado un chat con él.

### Obtén tu ID de chat

Envía cualquier mensaje a [@userinfobot](https://t.me/userinfobot) en Telegram para ver tu ID de chat numérico.

### Envía la prueba

Introduce ese ID de chat en **Send Test Message** y haz clic en **Send Test Message**. Confirma que el mensaje de prueba llega a Telegram.
:::

## Activa Telegram en los proyectos

:::steps
### Activa Telegram en cada proyecto

Telegram empieza desactivado en cada proyecto nuevo. Un Propietario del proyecto, un **Administrador de facturación** o alguien con **Manage Billing** activa **Telegram** en **Ajustes del proyecto → Notificaciones → Canales de notificación**. Un Administrador del proyecto no puede cambiar este interruptor.

### El equipo vincula sus cuentas

Los miembros del equipo abren **Ajustes de usuario → Métodos de notificación → Telegram** y hacen clic en **Add Telegram Account**. El cuadro de diálogo **Verify Telegram Account** se abre de inmediato para escanear el código QR, hacer clic en **Open in Telegram** o copiar el comando `/start` en Telegram y después hacer clic en **I've sent the message — check**.

### Elige eventos y reglas de guardia

Verificar la cuenta añade de inmediato las reglas de guardia predeterminadas. Cada persona puede elegir qué actualizaciones llegan a Telegram en **Ajustes de usuario → Ajustes de notificación** y ajustar su orden de aviso en **Ajustes de usuario → Cómo contactarme**.
:::

## Sondeo vs. webhook

Las personas vinculan su cuenta de Telegram enviando `/start <code>` a tu bot. OneUptime puede recibir esos mensajes de dos formas:

| Modo | Ideal para | Acceso entrante necesario |
| --- | --- | --- |
| **Poll Telegram for Messages** (predeterminado) | Casi cualquier instalación, incluso detrás de una VPN o un cortafuegos | Ninguno (solo HTTPS saliente) |
| **Webhook** (opcional) | Instalaciones públicas por HTTPS que prefieren envío inmediato desde Telegram | `POST /api/notification/telegram/webhook` por HTTPS |

### Sondeo (recomendado)

**Connect Bot** activa **Poll Telegram for Messages** automáticamente. OneUptime recoge los nuevos mensajes `/start` de Telegram cada pocos segundos por HTTPS saliente, sin secreto de webhook y sin reglas entrantes en el cortafuegos. Si el bot ya tenía un webhook registrado, OneUptime lo elimina automáticamente porque Telegram entrega las actualizaciones de un bot a un webhook o a `getUpdates`, nunca a ambos.

### Webhook (opcional)

Si tu servidor es accesible mediante HTTPS público y prefieres que Telegram envíe los mensajes `/start` directamente a OneUptime:

:::steps
### Abre More settings

En **Admin Dashboard → Ajustes → Telegram**, despliega **More settings** al final de la página.

### Desactiva el sondeo

Desactiva **Poll Telegram for Messages**.

### Registra el webhook en un clic

Haz clic en **Register Webhook**. OneUptime genera un token secreto seguro de 43 caracteres, lo guarda y llama automáticamente a la API `setWebhook` de Telegram para `POST /api/notification/telegram/webhook`.
:::

Desde la misma sección puedes hacer clic en **Check Status** para consultar la URL registrada actualmente en Telegram, las actualizaciones pendientes y el último error de entrega, hacer clic en **Rotate Secret** para generar un nuevo secreto `X-Telegram-Bot-Api-Secret-Token` y actualizar Telegram, o desplegar **Show manual curl command** si registras el webhook con una URL de proxy inverso personalizada.

Telegram envía solicitudes de webhook desde `149.154.160.0/20` y `91.108.4.0/22`, por lo que los cortafuegos pueden restringir el tráfico entrante a esos rangos. Consulta [Detrás de una VPN o un cortafuegos](/docs/self-hosted/behind-a-firewall#telegram).

## Solución de problemas

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram impide que un bot escriba a un usuario hasta que ese usuario inicie un chat con el bot. Abre tu bot en Telegram, envía `/start` y vuelve a probar **Send Test Message**.
:::

:::details "Telegram did not accept this bot token" o "Unauthorized"
Comprueba que copiaste el token completo de `@BotFather` (`digits:characters`), sin espacios ni texto adicional. Si el token se revocó en `@BotFather`, haz clic en **Edit Bot** y guarda el token vigente.
:::

:::details Los miembros del equipo no pueden añadir una cuenta de Telegram en un proyecto
Telegram empieza desactivado en todos los proyectos. Pide a un Propietario del proyecto, un **Administrador de facturación** o alguien con **Manage Billing** que active **Telegram** en **Ajustes del proyecto → Notificaciones → Canales de notificación**.
:::

:::details La verificación de la cuenta se queda en «Still waiting»
Despliega **More settings** en **Admin Dashboard → Ajustes → Telegram**. Si **Poll Telegram for Messages** está activado, comprueba que el servidor pueda llegar a `api.telegram.org` por HTTPS. Si usas un webhook, haz clic en **Check Status** para confirmar que Telegram llega a tu endpoint HTTPS sin errores de certificado ni de cortafuegos.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram solo entrega webhooks a endpoints HTTPS públicos con un certificado TLS de confianza. Mantén **Poll Telegram for Messages** activado si tu servidor OneUptime funciona sobre HTTP simple o en una red privada.
:::

## Siguientes pasos

:::cards
- [Métodos de notificación](/docs/notifications/notification-methods): Cómo vinculan y verifican su cuenta de Telegram los miembros de guardia.
- [Detrás de una VPN o un cortafuegos](/docs/self-hosted/behind-a-firewall#telegram): Mantén OneUptime fuera de Internet público mientras usas alertas de Telegram.
- [Paso de flujo de trabajo de Telegram](/docs/integrations/telegram): Publica actualizaciones de alertas e incidentes en un grupo o canal de Telegram desde un flujo de trabajo.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Mide las tasas de entrega y los fallos de Telegram.
:::
