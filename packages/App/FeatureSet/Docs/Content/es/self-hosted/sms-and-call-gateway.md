# Pasarela de SMS y llamadas

OneUptime puede enviar sus SMS y llamadas a través de una pasarela que gestionas tú, en lugar de Twilio. Úsala cuando tus normas exijan que cada mensaje pase por tu propio proveedor de SMS y voz, o por un sistema que lo revise antes de que salga de tu red. OneUptime envía cada SMS y cada llamada a tu pasarela como una solicitud JSON firmada, y tu pasarela la entrega.

:::cards
- [Configurar la pasarela](#configurar-la-pasarela): Una URL y un secreto de firma que se crea por ti.
- [Qué recibe tu pasarela](#qué-recibe-tu-pasarela): Una solicitud JSON firmada por cada SMS o llamada.
- [Llamadas en otros idiomas](#llamadas-en-otros-idiomas): Cada llamada, en el idioma en que su destinatario usa OneUptime.
- [Actuar sobre un aviso](#actuar-sobre-un-aviso): Reconocer, escalar o resolver desde una llamada o una respuesta.
- [Entrega y reintentos](#entrega-y-reintentos): Qué ocurre cuando tu pasarela no responde.
:::

## Cómo funciona

```mermaid title="Un SMS a través de tu propia pasarela"
flowchart TB
    OneUptime["OneUptime"]
    Gateway["Tu pasarela"]
    Provider["Tu proveedor<br/>de SMS y voz"]
    Phone["Teléfono"]
    OneUptime -->|"solicitud JSON firmada"| Gateway
    Gateway --> Provider
    Provider --> Phone
```

La pasarela ocupa el lugar de la cuenta de Twilio propia del servidor para todo lo que pasaría por ella: avisos de guardia, notificaciones, códigos de verificación y SMS a los suscriptores de las páginas de estado. Los proyectos que añaden su propia configuración de Twilio, en la tarjeta **Configuración de Twilio** de **Ajustes del proyecto > Notificaciones > Canales de notificación**, siguen enviando a través de esa configuración. Los interruptores de SMS y llamadas de cada proyecto, y su saldo donde la facturación está activada, se comprueban igual que con Twilio.

## Configurar la pasarela

:::steps
1. En el Admin Dashboard, ve a **Ajustes > Llamadas y SMS** y haz clic en **Edit Provider** en la tarjeta **SMS and Call Provider**.
2. Elige **Your own gateway** e introduce la **Gateway URL**. La pasarela puede estar en tu red privada.
3. Guarda. OneUptime crea un secreto de firma por ti. Cópialo de la tarjeta a tu pasarela.
4. Haz clic en **Comprobar puerta de enlace**. Tu pasarela debe responder con un estado 2xx y no enviar nada.
:::

Para sustituir el secreto, vacía **Signing Secret** en **Más campos** y guarda: OneUptime crea uno nuevo. Para volver a Twilio, elige **Twilio** y guarda. Si los SMS y las llamadas tienen cada uno su propio proveedor en **Proveedores de SMS y llamadas**, esta tarjeta no aparece: elige allí **Custom Webhook Gateway** para cada uno.

## Qué recibe tu pasarela

Cada SMS y cada llamada es una solicitud `POST` con un cuerpo JSON y estos encabezados:

| Encabezado | Valor |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | `sms`, `call` o `test` |
| `X-OneUptime-Signature` | `sha256=` seguido del HMAC-SHA256 del cuerpo en hexadecimal, con el secreto de firma como clave |
| `User-Agent` | `OneUptime-CallAndSmsGateway/1.0` |

```json title="Un aviso de guardia por SMS"
{
  "version": 1,
  "event": "sms",
  "id": "7c5b0d0e-3e5f-4d1a-9a4f-2b8e6c1d9f00",
  "sentAt": "2026-10-27T09:30:00.000Z",
  "to": "+15551234567",
  "message": "OneUptime: A new alert has been created. Alert #42: Database is down…",
  "isSensitive": false,
  "project": {
    "id": "0f6b8c3a-1d2e-4f5a-8b9c-0d1e2f3a4b5c",
    "name": "Production"
  },
  "actions": {
    "acknowledge": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…",
    "escalate": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/escalate?token=…",
    "resolve": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/resolve?token=…"
  },
  "inLanguage": null
}
```

| Campo | Qué es |
| --- | --- |
| `version` | Siempre `1` para esta forma. Solo se le añaden campos. |
| `event` | `sms`, `call` o `test`, como en `X-OneUptime-Event`. |
| `id` | Único para este mensaje e igual en cada intento de entregarlo: úsalo para ignorar un mensaje que ya enviaste. |
| `sentAt` | Cuándo lo envió OneUptime, en ISO 8601. |
| `to` | El número de teléfono, en formato E.164. `null` en una prueba. |
| `message` | El SMS, o lo que dice la llamada. Un SMS tiene como máximo 1600 caracteres, y el texto de una llamada como máximo 16 384. Un texto más largo se corta y termina con una nota que indica que el resto está en OneUptime. |
| `isSensitive` | `true` para un código de verificación. Mantén el mensaje, y el de `inLanguage`, fuera de tus propios logs. |
| `project` | El `id` y el `name` del proyecto, o `null` cuando no lo envió ningún proyecto. |
| `actions` | Para un aviso de guardia, los enlaces que actúan sobre él. `null` en los demás casos. |
| `inLanguage` | Para una llamada a alguien que usa OneUptime en un idioma distinto del inglés: `language`, el código del idioma, y `message`, lo que dice la llamada en ese idioma. `null` en los demás casos, y en todo SMS, que ya está en el idioma de la persona. Consulta [Llamadas en otros idiomas](#llamadas-en-otros-idiomas). |
| `statusCallbackUrl` | Adónde informa tu pasarela de qué fue del mensaje, mientras **Devolución de llamada de estado** está activado. Si no, se omite. Consulta [Entrega y reintentos](#entrega-y-reintentos). |

Una llamada se describe en lugar de guionizarse: `message` es lo que dice, sin el «pulse 1 para reconocer» de Twilio. Ofrece las acciones a tu manera, por ejemplo con pulsaciones de teclas, y llama al enlace correspondiente.

### Llamadas en otros idiomas

Una llamada a alguien que usa OneUptime en otro idioma lleva sus palabras dos veces: en inglés, en `message`, como toda llamada, y en su idioma, en `inLanguage`. Tu pasarela elige la voz, así que OneUptime no puede saber qué idiomas habla. Cuando tu pasarela tenga una voz de `inLanguage.language`, haz que esa voz diga `inLanguage.message`. Cuando no tenga ninguna, haz que diga `message` en inglés. Nunca des las palabras de un idioma a la voz de otro idioma: no se entenderían. Una pasarela que solo lee `message` sigue funcionando como antes y habla en inglés.

```json title="Una llamada a alguien que lee en alemán"
{
  "event": "call",
  "message": "This is a call from OneUptime. Your verification code is 4  8  2  9  1  3. …",
  "isSensitive": true,
  "inLanguage": {
    "language": "de",
    "message": "Dies ist ein Anruf von OneUptime. Ihr Bestätigungscode lautet 4  8  2  9  1  3. …"
  }
}
```

El código del idioma es una etiqueta BCP 47, uno de los idiomas en que está escrito OneUptime: `de`, `fr`, `es`, `it`, `pt`, `nl`, `da`, `no`, `sv`, `ru`, `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `fa` y `ar`. `es` es el español de España, `pt` el portugués de Brasil, `no` el noruego bokmål, `ar` el árabe estándar moderno, y los dos códigos chinos son mandarín, en caracteres simplificados y en caracteres tradicionales. El persa está entre ellos: Twilio no tiene ninguna voz en persa, así que a través de Twilio una llamada a alguien que usa OneUptime en persa es en inglés, pero tu pasarela puede tener una. Un código de verificación se escribe dígito a dígito, con dos espacios entre dígitos: haz que tu voz lea los dígitos uno a uno, despacio, en lugar de como un número.

### Comprobar la firma

Calcula el HMAC del cuerpo sin procesar de la solicitud, antes de analizarlo, y compáralo con el encabezado. La comprobación es la misma que para un [canal personalizado](/docs/self-hosted/custom-notification-channels#comprobar-la-firma), así que un solo verificador sirve para ambos:

```javascript title="Node.js"
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
  const received = String(signatureHeader || "");

  return (
    received.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(received), Buffer.from(expected))
  );
}
```

## Actuar sobre un aviso

Cuando la persona responde durante una llamada o con una respuesta, tu pasarela envía una solicitud `POST` al enlace correspondiente de `actions`. Los enlaces funcionan como los de un canal personalizado: no necesitan clave de API, cada uno lleva un token solo para ese aviso, válido durante 7 días, y la acción queda registrada como hecha por la persona a la que se avisó. Consulta [Actuar sobre un aviso](/docs/self-hosted/custom-notification-channels#actuar-sobre-un-aviso) para ver cada acción y la respuesta.

```bash title="Reconocer un aviso"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

## Entrega y reintentos

Una solicitud cuenta como entregada cuando tu pasarela responde con un estado 2xx en 10 segundos. Una solicitud a la que no respondió, o a la que respondió con 408, 429 o un estado 5xx, se envía de nuevo al cabo de 1 segundo y de otros 4 segundos: tres intentos en total. Con cualquier otro estado 4xx no se vuelve a enviar.

El registro de SMS o de llamadas, y para un aviso de guardia el registro de guardia de la persona, dice `Sent to the SMS and call gateway (HTTP 200).` o por qué no se entregó, nunca la URL. Un SMS aparece como enviado en cuanto tu pasarela lo acepta, y el número desde el que salió queda en blanco. Para que OneUptime muestre si llegó al teléfono, activa **Devolución de llamada de estado** en **Más campos** del proveedor (`enableStatusCallback` en su configuración JSON). Un SMS o una llamada lleva entonces `statusCallbackUrl`: cuando tu pasarela sabe más, envía allí una solicitud `POST` con un cuerpo JSON como `{"status": "delivered"}`, firmada en `X-OneUptime-Signature` con el secreto de firma, igual que OneUptime firma las suyas. `status` es `delivered`, `undelivered` o `failed` en un SMS, y `completed`, `busy`, `no-answer`, `voicemail` o `failed` en una llamada, y `statusMessage` puede decir por qué.

## Solicitudes de prueba

**Comprobar puerta de enlace** envía una solicitud con `event` en `test`, y `to`, `project`, `actions` e `inLanguage` en `null`. Respóndela con un estado 2xx y no envíes nada.

## Próximos pasos

:::cards
- [Canales de notificación personalizados](/docs/self-hosted/custom-notification-channels): Avisar a las personas a través de tu propia aplicación.
- [Notificaciones push](/docs/self-hosted/push-notifications): Desactivar el push en todo el servidor.
- [Integración de Twilio](/docs/self-hosted/twilio-integration): Enviar a través de Twilio en su lugar.
- [Acceso a red privada](/docs/self-hosted/private-network-access): A qué puede llegar tu servidor en tu propia red.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Contar los mensajes que tu pasarela acepta y rechaza.
:::
