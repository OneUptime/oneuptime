# Componentes de flujo de trabajo

Los componentes son los bloques que añades después del disparador. Cada uno hace una sola cosa — envía un mensaje, llama a una API, comprueba una condición, cambia un registro de OneUptime — y después toma una de sus salidas hacia los bloques conectados a ella. Esta página es el catálogo: lo que necesita cada bloque, lo que devuelve y cuándo toma cada salida.

Rara vez la necesitarás abierta mientras construyes. Los ajustes de cada bloque terminan con **Cómo se usa**: qué hace el bloque, los pasos para configurarlo, un ejemplo construido a partir de tu propio flujo de trabajo y los errores más habituales. Para añadir y conectar bloques, consulta [Crear un flujo de trabajo](/docs/workflows/authoring).

:::cards
- [Enviar un mensaje](#slack): Slack, Microsoft Teams, Discord, Telegram, IRC, Mattermost y correo electrónico.
- [Llamar a una API](#api): Envía una solicitud a cualquier API HTTP y lee la respuesta.
- [Añadir lógica](#conditions): Ramifica según un valor, transforma datos, espera o registra.
- [Trabajar con registros de OneUptime](#componentes-de-datos-de-oneuptime): Busca, crea, actualiza y elimina monitores, incidentes y más.
:::

## ¿Qué componente debo usar?

| Para…                                                         | Usa                                                               |
| ------------------------------------------------------------- | ----------------------------------------------------------------- |
| Publicar en una herramienta de chat                           | [Slack](#slack), [Microsoft Teams](#microsoft-teams), [Discord](#discord), [Telegram](#telegram), [IRC](#irc) o [Mattermost](#mattermost) |
| Enviar un correo a través de tu propio servidor de correo     | [Email](#email)                                                   |
| Avisar a una persona, a un equipo o a quien esté de guardia | [Paging](#paging) |
| Llamar a cualquier otra API o a tu propio servicio            | [API](#api)                                                       |
| Resumir, clasificar o redactar texto                          | [Generate Text with AI](#generate-text-with-ai)                   |
| Tomar un camino u otro según un valor                         | [Conditions](#conditions)                                         |
| Tomar uno de varios caminos según un valor                    | [Switch / Case](#switch-case)                                     |
| Seguir solo cuando unas líneas de JavaScript lo digan | [Check With JavaScript](#check-with-javascript) |
| Transformar datos entre dos bloques                           | [JSON](#json) o [Custom Code](#custom-code)                       |
| Esperar antes del bloque siguiente                            | [Sleep](#sleep)                                                   |
| Iniciar otro flujo de trabajo                                 | [Execute Workflow](#execute-workflow)                             |
| Adjuntar a un correo electrónico las imágenes que muestra el Markdown de un registro | [Obtener archivos del Markdown](#get-files-from-markdown) |
| Adjuntar a un correo electrónico los adjuntos de una nota, o los campos personalizados de archivo de un registro | [Obtener adjuntos del registro](#get-attachments-from-record) |
| Leer o cambiar incidentes, monitores y otros registros        | [Componentes de datos de OneUptime](#componentes-de-datos-de-oneuptime)  |
| Abrir, reconocer y resolver incidentes o alertas por los problemas de otra herramienta | [Incidentes y alertas de otras herramientas](#incidentes-y-alertas-de-otras-herramientas) |
| Reconocer o cerrar un problema de Zabbix | [Zabbix](#zabbix) |
| Pedir a una persona que apruebe una corrección en una nube OpenStack | [Propose an OpenStack fix](#propose-an-openstack-fix) |

Un bloque dedicado es mejor que uno genérico: el bloque de Slack conoce los límites de Slack, y un bloque de registros conoce los campos del registro, así que obtienes errores y registros más claros que con un bloque **API** que haga el mismo trabajo.

## Cómo funciona cada bloque

Un bloque se ejecuta cuando el bloque anterior toma la salida conectada a él. Lee sus ajustes, hace su trabajo y después toma una de sus salidas. Solo los bloques conectados a esa salida se ejecutan a continuación.

```mermaid title="Un bloque toma una de sus salidas"
flowchart TB
    trigger["Al crear Incidente"] -->|"Éxito"| post["Llamada a API POST (JSON)"]
    post -->|"Éxito: una respuesta 2xx"| slack["Enviar mensaje a Slack"]
    post -->|"Error: sin respuesta, o no 2xx"| log["Registro"]
```

- Los **Ajustes** son lo que rellenas. Los ajustes marcados **(Opcional)** pueden dejarse vacíos. Los ajustes menos usados están plegados en **Más campos**.
- Las **Salidas** son los puntos del borde inferior. La mayoría de los bloques tienen **Éxito** y **Error**; [Conditions](#conditions) tiene **Sí** y **No**, y [Switch / Case](#switch-case) tiene una por cada uno de sus casos, además de **Predeterminado**.
- Los **Retornos** son los valores que un bloque pasa a los bloques posteriores, como el **Cuerpo de la respuesta** de una API. Un bloque posterior lee uno con `{{local.components.<block ID>.returnValues.<value ID>}}`; el botón **{ }** de un ajuste lo inserta por ti. Consulta [Variables](/docs/workflows/variables#salidas-de-componentes-datos-de-bloques-anteriores).

Un bloque que toma **Error** pasa el fallo a los bloques conectados a **Error**, y la ejecución sigue ahí. Si no hay nada conectado a **Error**, la ejecución falla: lo demás que estaba haciendo sigue en marcha, después termina con el estado **Error**, y la entrada del bloque en los **Pasos** de la ejecución dice por qué. En cambio, un ajuste obligatorio vacío, o un ajuste que nunca puede funcionar, detiene la ejecución con un error.

## API

Haz una solicitud HTTP a cualquier URL. Hay un bloque por método: **Llamada a API GET (JSON)**, **Llamada a API POST (JSON)**, **Llamada a API PUT (JSON)**, **Llamada a API PATCH (JSON)** y **Llamada a API DELETE (JSON)**.

| Ajuste              | Qué hace                                                                                                                             |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **URL**             | La dirección a la que llamar, `http` o `https`.                                                                                      |
| **Cuerpo de la solicitud**    | El JSON que enviar. Normalmente solo lo necesitan las solicitudes `POST`, `PUT` y `PATCH`.                                           |
| **Encabezados de la solicitud** | Las cabeceras que enviar, como una clave de API. En **Más campos**. Sus valores se ocultan en el registro de la ejecución.            |
| **Permitir certificados autofirmados** | En **Más campos**, desactivado por defecto. Activado, el bloque acepta cualquier certificado que muestre el servidor, así que uno autofirmado funciona, pero no comprueba ni el nombre de host ni las fechas de validez, y cualquiera en la ruta de red podría leer la solicitud, encabezados incluidos, y cambiar la respuesta. |
| **Certificado de la CA** | En **Más campos**, mientras **Permitir certificados autofirmados** está desactivado. El certificado, en PEM, de la CA que firmó el certificado del servidor, o el propio del servidor si es autofirmado. El bloque confía entonces solo en ese certificado, y sigue comprobando el nombre de host y las fechas de validez. |
| **Intentos de reintento** | En **Más campos**, opcional. Número de reintentos si la solicitud falla por un error transitorio (0 a 5). Por defecto es 0. |
| **Retraso de reintento (ms)** | En **Más campos**, opcional. Retraso inicial en milisegundos antes del primer reintento (se duplica en cada intento). Por defecto es 1000. |

| Salida      | Cuándo                                                                                         |
| ----------- | ---------------------------------------------------------------------------------------------- |
| **Éxito** | El servidor respondió con un estado 2xx.                                                       |
| **Error**   | La solicitud falló: no se pudo llegar al servidor, o respondió con cualquier otro estado.      |

En ambos casos, el bloque devuelve **Estado de la respuesta**, **Encabezados de respuesta** y **Cuerpo de la respuesta**, además de **Error** con el motivo cuando falló. Lee un campo de una respuesta JSON añadiendo su nombre a la referencia, como en `{{local.components.api-get-1.returnValues.response-body.id}}`.

Un bloque lee como mucho 10 MB de una respuesta. Una respuesta mayor no se lee: el bloque toma **Error**, con el motivo.

Las redirecciones no se siguen, así que apunta el bloque a la dirección que responde. Las solicitudes salen de OneUptime: una URL que se resuelve a una dirección de red privada se rechaza a menos que un administrador autoalojado la permita, y la ejecución se detiene con el motivo. Consulta [Acceso de red saliente](/docs/workflows/configuration#acceso-de-red-saliente).

Un servidor cuyo certificado firmó él mismo, o firmó tu propia CA, se rechaza hasta que el bloque confíe en él: el bloque toma **Error**, no se envía nada y **Error** dice qué cambiar. Pega el certificado que lo firmó en **Certificado de la CA**: el de la CA, o el propio del servidor si es autofirmado. El bloque comprueba entonces el certificado del servidor con él, nombre de host y fechas de validez incluidos, así que un servidor que solo se hace pasar por el tuyo sigue siendo rechazado. Activa **Permitir certificados autofirmados** solo si no puedes pegar uno. Cualquiera de los dos se aplica solo a la solicitud de este bloque, nunca a otro bloque, a otra solicitud de OneUptime ni a la conexión con un proxy de salida. Un servidor con un certificado así suele estar en tu propia red, a la que el bloque solo llega cuando un administrador autoalojado permite las direcciones de red privada, como se indica arriba.

**Llamada a API GET por ID (JSON)** lee un elemento por un ID que llegó de otra parte, como la clave de incidencia que envió un webhook. Pon `{id}` en su **URL** donde va el ID, como en `https://your-domain.atlassian.net/rest/api/3/issue/{id}`, y el ID en **ID**. El bloque solo coloca el ID cuando es un ID simple, de como mucho 200 letras, dígitos, guiones y guiones bajos, y aun así lo codifica con porcentajes: cualquier otra cosa, como `x/../users`, toma **Error** antes de enviar ninguna solicitud, de modo que un texto de fuera no puede llevar la solicitud a otro sitio. Por lo demás funciona como **Llamada a API GET (JSON)** y devuelve los mismos valores.

## AI

### Generate Text with AI

Genera una respuesta de texto a partir de un prompt y un contexto JSON opcional. El bloque usa el proveedor de LLM predeterminado del proyecto, o el proveedor global de la instalación cuando el proyecto no tiene ninguno. Los proveedores se configuran de forma centralizada en **Ajustes del proyecto → IA → Proveedores de LLM**; sus claves y endpoints nunca son ajustes del bloque.

| Ajuste                    | Qué hace                                                                                                                                                          |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Instrucciones del sistema**   | Indicaciones opcionales sobre el papel, el tono y las restricciones del modelo.                                                                                  |
| **Indicación**                | La tarea. Se envía exactamente como la escribes, así que el Markdown sirve, y puede incluir variables y valores de bloques anteriores.                           |
| **Contexto**               | JSON opcional que envías deliberadamente. Se añade después de un marcador explícito de fin de mensaje y se trata como datos no fiables.                          |
| **Temperatura**           | En **Más campos**. La variación, de `0` a `1`; el valor predeterminado es `0.2`, para una automatización predecible. Los modelos actuales de Claude, Opus 4.7 y posteriores y todos los modelos Claude 5, eligen su propio muestreo: OneUptime omite **Temperatura** en sus solicitudes, así que no tiene ningún efecto en ellos. |
| **Máximo de tokens de salida** | En **Más campos**. De `1` a `4096`; el valor predeterminado es `1024`.                                                                                           |
| **Usar herramientas de observabilidad** | En **Más campos**. Desactivado por defecto. Al activarlo, el modelo puede ejecutar consultas limitadas de solo lectura sobre los registros, métricas, trazas, excepciones, incidentes, SLO y cambios recientes de este proyecto. |
| **Máximo de pasos** | En **Más campos** cuando **Usar herramientas de observabilidad** está activado. De `1` a `15`; el valor predeterminado es `5`. |
| **Esquema JSON de salida** | En **Más campos**. Esquema JSON opcional. Cuando está definido, la respuesta se analiza y valida según el esquema y se devuelve en **Salida estructurada**. |

System Instructions, Prompt y el Context serializado están limitados en conjunto a 50.000 caracteres. Una imagen incrustada en ellos en base64, como la captura de pantalla de un monitor sintético en la descripción de un incidente, se sustituye por una nota breve como `[image omitted: PNG, 340 KB]` antes de medirlos, porque el modelo lee texto, no imágenes. El registro de la ejecución dice qué se omitió. La solicitud al proveedor dura como máximo 60 segundos y se intenta una sola vez. Como máximo pueden ejecutarse a la vez tres solicitudes de IA de flujos de trabajo por proyecto.

Devuelve **Respuesta** (el texto generado), **Salida estructurada** (JSON validado cuando **Esquema JSON de salida** está definido), **Proveedor** y **Modelo** (lo que respondió), **Total de tokens** y **Tokens de finalización** (el uso que informó el proveedor), **Llamadas a herramientas** y **Pasos usados** (uso de herramientas de solo lectura y turnos del modelo), **ID del registro de LLM** (la entrada de la llamada en los registros de IA) y **Error**.

Conecta **Éxito** a los bloques que usan la respuesta, y **Error** a una alternativa: los fallos de validación, acceso, proveedor, presupuesto, facturación y tiempo de espera lo toman todos. Por defecto el bloque no envía herramientas; cuando **Usar herramientas de observabilidad** está activado, solo están disponibles consultas de OneUptime de solo lectura, así que el modelo no puede cambiar datos ni llamar a API externas por su cuenta.

> [!WARNING]
> La salida del modelo es texto no fiable. Revísala antes de que llegue a los clientes, y nunca dejes que solo un texto libre de la IA decida una acción destructiva. Consulta [Componentes de IA](/docs/workflows/configuration#componentes-de-ia) para ver qué se envía al proveedor, qué se registra y cuánto cuesta.

## Slack

Publica un mensaje en un canal de Slack a través de la conexión de Slack de tu proyecto o de un webhook entrante.

| Ajuste                         | Qué hace                                                                                                                                                                                                     |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Canal de Slack conectado** | Opcional. Un canal de tu espacio de trabajo de Slack conectado, o un nombre o ID de canal. Déjalo vacío para usar una URL de webhook entrante de Slack. |
| **URL del webhook entrante de Slack** | El webhook del canal en el que publicar. Debe empezar por `https://hooks.slack.com/services/`. La guía de Slack para [crear uno](https://api.slack.com/messaging/webhooks) lleva un par de minutos.            |
| **Texto del mensaje**               | El texto que enviar. Se envía exactamente como lo escribes, así que usa el formato propio de Slack: `*bold*`, `_italic_`, `~strikethrough~` y `<https://example.com|a link>`. Un texto más largo que una sección de Slack (3.000 caracteres) se envía en varias; a partir de diez secciones se corta y termina con "… (truncated — see OneUptime for the full text)". |
| **Intentos de reintento** | En **Más campos**, opcional. Número de reintentos si la solicitud falla por un error transitorio (0 a 5). Por defecto es 0. |
| **Retraso de reintento (ms)** | En **Más campos**, opcional. Retraso inicial en milisegundos antes del primer reintento (se duplica en cada intento). Por defecto es 1000. |

**Éxito** salta cuando Slack aceptó el mensaje y **Error** cuando lo rechazó, con el motivo de Slack en **Error**. Con un **Canal de Slack conectado**, el bloque publica a través de la conexión de Slack de tu proyecto; sin él, a través del webhook de sus ajustes.

## Microsoft Teams

Publica un mensaje en un canal de Microsoft Teams. El bloque se llama **Enviar mensaje a Teams**.

| Ajuste                         | Qué hace                                                                                                                                                                                                                                       |
| ------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Equipo de Teams conectado** | Opcional. Un equipo de tu espacio de trabajo conectado de Microsoft Teams, o un ID de equipo, usado con un canal de Teams conectado. |
| **Canal de Teams conectado** | Opcional. Un canal de tu espacio de trabajo conectado de Microsoft Teams, o un nombre o ID de canal. Déjalo vacío para usar una URL de webhook entrante de Teams. |
| **URL del webhook entrante de Teams** | El webhook del canal en el que publicar, una URL `https` en `office.com`, `office365.com`, `logic.azure.com`, `logic.azure.us`, `environment.api.gov.powerplatform.microsoft.us`, `environment.api.high.powerplatform.microsoft.us`, `environment.api.appsplatform.us` o `environment.api.powerplatform.com`. La guía de Microsoft muestra cómo [crear uno con Workflows de Teams](https://support.microsoft.com/en-us/teams/apps-service/create-incoming-webhooks-with-workflows-for-microsoft-teams). |
| **Texto del mensaje**               | El texto que enviar. Un mensaje más grande de lo que admite un webhook entrante (unos 12.000 caracteres, medidos tal como se envían) se corta y termina con "… (truncated — see OneUptime for the full text)".                                    |
| **Intentos de reintento** | En **Más campos**, opcional. Número de reintentos si la solicitud falla por un error transitorio (0 a 5). Por defecto es 0. |
| **Retraso de reintento (ms)** | En **Más campos**, opcional. Retraso inicial en milisegundos antes del primer reintento (se duplica en cada intento). Por defecto es 1000. |

## Discord

Publica un mensaje en un canal de Discord a través de un webhook entrante.

| Ajuste                           | Qué hace                                                                                                                                           |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **URL del webhook entrante de Discord** | El webhook del canal, una URL `https` en `discord.com` o `discordapp.com`.                                                                         |
| **Texto del mensaje**                 | El texto que enviar. Un mensaje de más de 2.000 caracteres, el límite de Discord, se corta y termina con "… (truncated — see OneUptime for the full text)". |
| **Intentos de reintento** | En **Más campos**, opcional. Número de reintentos si la solicitud falla por un error transitorio (0 a 5). Por defecto es 0. |
| **Retraso de reintento (ms)** | En **Más campos**, opcional. Retraso inicial en milisegundos antes del primer reintento (se duplica en cada intento). Por defecto es 1000. |

## Telegram

Envía un mensaje a un chat de Telegram con un bot.

| Ajuste                 | Qué hace                                                                                                                                           |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Token del bot de Telegram** | El token que BotFather dio a tu bot, como `123456789:ABCdef…`. Un token con cualquier otra forma detiene la ejecución, sin que el token se escriba en el registro. |
| **ID del chat**            | El chat en el que publicar: su ID, o el `@username` de un canal. Añade primero el bot al grupo o al canal. Para escribir a una persona, esta debe haber iniciado un chat con el bot. |
| **Texto del mensaje**       | El texto que enviar. Un mensaje de más de 4.096 caracteres, el límite de Telegram, se corta y termina con "… (truncated — see OneUptime for the full text)". |

Cuando Telegram rechaza el mensaje, **Error** salta con el motivo de Telegram.

## IRC

Publica un mensaje en un canal de IRC de cualquier red de IRC: Libera.Chat, OFTC o un servidor propio. IRC no tiene webhooks, así que el bloque se conecta él mismo al servidor, entra en el canal, envía el mensaje y se va.

| Ajuste           | Qué hace                                                                                                                                                                                                                                           |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Servidor IRC**   | El nombre de host del servidor, como `irc.libera.chat`. Solo el nombre: sin `ircs://` y sin puerto.                                                                                                                                                |
| **Canal**      | El canal en el que publicar, como `#ops`. Tiene que ser un canal: un apodo escrito aquí se rechaza en lugar de recibir un mensaje privado.                                                                                                          |
| **Texto del mensaje** | El texto que enviar. Cada línea sale como un mensaje de IRC propio, y una línea larga se divide para que quepa. Un mensaje se envía como máximo en 15 líneas de IRC: uno más largo se recorta, y su última línea lo indica. IRC no tiene Markdown, así que el texto se envía tal cual; los códigos de formato propios de IRC, como la negrita y los colores, funcionan. |

En **Más campos**:

| Ajuste                                   | Qué hace                                                                                                                                                                                                           |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Apodo**                             | Quién envía el mensaje. Por defecto `OneUptime`. Si el apodo está ocupado, el bloque lo prueba con un guion bajo o un número añadido, y después con uno en lugar de sus últimos caracteres, para un servidor que no admite un apodo más largo. |
| **Puerto**                                 | El puerto del servidor. Por defecto `6697`, o `6667` con **Desactivar TLS** activado.                                                                                                                                 |
| **Desactivar TLS**                          | El bloque se conecta con TLS y comprueba el certificado del servidor. Actívalo solo para un servidor que no ofrezca TLS; cualquier contraseña se envía entonces sin cifrar. Para confiar en un certificado de tu propia autoridad de certificación, una instalación autoalojada define en su lugar `TRUSTED_CA_CERTIFICATES_FILE` en Docker Compose, o `ssl.trustedCaBundle` en Kubernetes. Cualquiera de los dos define `NODE_EXTRA_CA_CERTS` para OneUptime. |
| **Clave del canal**                          | La clave de un canal que la tenga (modo `+k`).                                                                                                                                                                     |
| **Enviar sin unirse**                 | Publica sin entrar en el canal, para que el canal no vea al bloque llegar e irse. Solo funciona donde el canal acepta mensajes de fuera (sin modo `+n`).                                                           |
| **Contraseña del servidor**                      | Una contraseña que el servidor o tu bouncer piden al conectar.                                                                                                                                                    |
| **Usuario SASL** y **Contraseña SASL**    | Inicia sesión en tu cuenta en las redes que usan SASL, como Libera.Chat, que lo exige para las conexiones desde algunas direcciones de nube y de VPN. Rellena los dos o ninguno.                                     |

**Éxito** salta cuando el servidor ha aceptado todas las líneas. El bloque lo comprueba pidiendo al servidor que responda a un ping después de la última línea: un servidor responde en orden, así que cualquier rechazo del mensaje llega antes. Un bouncer como ZNC responde él mismo al ping, así que el bloque escucha un segundo más para recibir la respuesta de la red que hay detrás.

**Error** salta cuando no se puede llegar al servidor, o este rechaza la conexión, el apodo, una contraseña o el canal, o rechaza el mensaje. Transmite el motivo, con las propias palabras del servidor cuando las dio. En cambio, un **Servidor IRC**, un **Canal** o un **Texto del mensaje** que falte, o un ajuste que nunca podría funcionar, detiene la ejecución.

Cada ejecución del bloque es una conexión propia, y las redes de IRC limitan la frecuencia con que una misma dirección puede conectarse: una ráfaga de mensajes puede rechazarse con un motivo como "Reconnecting too fast", y toma **Error** como cualquier otro rechazo. Para un flujo de trabajo que puede saltar muchas veces por minuto, reúne lo que tenga que decir en un solo mensaje, o envíalo a través de un servidor propio.

Guarda las contraseñas en [variables globales secretas](/docs/workflows/variables#variables-globales) y usa la variable en el ajuste; se ocultan en los registros de ejecución en cualquier caso. Las conexiones a direcciones de loopback (`localhost`, `127.0.0.1`), de enlace local y de metadatos de la nube se rechazan. En OneUptime Cloud, un servidor en una dirección de red privada, o un nombre que se resuelve a una, también se rechaza. Las instalaciones autoalojadas pueden llegar a un servidor de IRC de su propia red, a menos que `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` esté definido como `true`.

## Mattermost

Publica un mensaje en un canal de Mattermost a través de un webhook entrante, en Mattermost Cloud o en un servidor propio.

| Ajuste                              | Qué hace                                                                                                                                                                                                                                                                           |
| ----------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **URL del webhook entrante de Mattermost** | El webhook por el que publicar, tal como lo muestra Mattermost en Integrations, Incoming Webhooks: la dirección del servidor, después `/hooks/` y el ID del webhook. La guía de Mattermost muestra cómo [crear uno](https://docs.mattermost.com/developers/integrate/webhooks/incoming). |
| **Texto del mensaje**                    | El texto que enviar. Se envía exactamente como lo escribes, y Mattermost interpreta Markdown: `**bold**`, `_italic_`, enlaces, tablas y emojis como `:rotating_light:`. Una publicación de Mattermost admite 16.383 caracteres: un mensaje más largo se corta para que quepa y termina con "… (truncated — see OneUptime for the full text)". |

En **Más campos**:

| Ajuste       | Qué hace                                                                                                                                                                                                      |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Canal**  | Publica en otro sitio que no sea el canal del propio webhook: el nombre del canal tal como aparece en su URL, como `town-square`, o `@` y un nombre de usuario para un mensaje directo. Un webhook fijado a su canal rechaza cualquier otro. |
| **Nombre de usuario** | El nombre con el que publicar. Mattermost solo lo usa donde un administrador del sistema permite a las integraciones cambiar los nombres de usuario.                                                          |
| **URL del icono** | La imagen con la que publicar, una dirección `https`. Mattermost solo la usa donde un administrador del sistema permite a las integraciones cambiar los iconos de la imagen de perfil.                        |

**Éxito** salta cuando Mattermost aceptó el mensaje. **Error** salta cuando no se puede llegar al servidor o Mattermost rechaza el mensaje, y transmite el motivo de Mattermost. En cambio, un **URL del webhook entrante de Mattermost** o un **Texto del mensaje** que falte, una URL que no sea la de un webhook entrante, o un ajuste que nunca podría funcionar, detiene la ejecución.

Guarda la URL del webhook en una [variable global secreta](/docs/workflows/variables#variables-globales): cualquiera que la tenga puede publicar en el canal. Se oculta en los registros de ejecución en cualquier caso. El mensaje sale de OneUptime y las redirecciones no se siguen. Un webhook en una dirección de loopback (`localhost`, `127.0.0.1`), de enlace local o de metadatos de la nube se rechaza, y también uno en una dirección de red privada, a menos que un administrador autoalojado lo permita con `ALLOW_PRIVATE_NETWORK_WEBHOOKS` o `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`. Consulta [Acceso a red privada](/docs/self-hosted/private-network-access).

## Email

Envía un correo a través de un servidor SMTP que indicas en el bloque. El bloque se llama **Enviar correo**.

| Ajuste                                  | Qué hace                                                                                              |
| --------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| **Correo del remitente**                          | El remitente, por ejemplo `Alerts <alerts@company.com>`.                                              |
| **Correo del destinatario**                            | La dirección del destinatario. Separa varias direcciones con comas o puntos y comas.                  |
| **Asunto**                             | El asunto.                                                                                            |
| **Cuerpo del correo electrónico**                          | El mensaje, enviado como HTML.                                                                        |
| **Host SMTP** y **Puerto SMTP**           | El servidor de correo al que conectarse.                                                              |
| **Usuario SMTP** y **Contraseña SMTP**   | Opcionales. Rellena los dos o ninguno.                                                                |
| **Usar TLS implícito**                    | Actívalo para TLS implícito, normalmente en el puerto 465. Déjalo desactivado para STARTTLS, normalmente en el puerto 587. |

**Éxito** salta cuando el servidor SMTP aceptó el mensaje. **Error** salta cuando se rechaza el host SMTP, no se puede llegar al servidor o este rechaza el mensaje, y transmite el mensaje de error. En cambio, un **Correo del destinatario**, un **Correo del remitente**, un **Host SMTP** o un **Puerto SMTP** que falte detiene la ejecución.

El bloque se conecta directamente al servidor de sus ajustes. No usa los ajustes de [SMTP](/docs/emails/smtp) de tu proyecto ni el propio servidor de correo de OneUptime, y los correos que envía no aparecen en los registros de notificaciones. Para comprobar lo que hizo, mira las [Ejecuciones](/docs/workflows/runs-and-logs) del flujo de trabajo.

Las conexiones a direcciones de loopback (`localhost`, `127.0.0.1`), de enlace local y de metadatos de la nube se rechazan. En OneUptime Cloud, un host SMTP en una dirección de red privada, o un nombre que se resuelve a una, también se rechaza. Las instalaciones autoalojadas pueden llegar a un servidor de correo de su propia red, a menos que `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` esté definido como `true`. Un host rechazado toma la salida **Error**, y no se envía nada.

## Paging

Avisa a personas desde un flujo de trabajo: cada una recibe una llamada, un SMS, una notificación push o un correo, según indiquen sus propias reglas de guardia, hasta que alguien reconoce el aviso. Hay un bloque para cada forma de decir a quién avisar. En el panel **Añadir componente**, busca `page`.

| Bloque                      | A quién avisa |
| --------------------------- | ------------- |
| **Avisar a usuarios**              | A las personas que nombras. |
| **Avisar a un equipo**             | A todos los miembros de un equipo. |
| **Avisar a quien está de guardia** | A quien esté de guardia en una programación de guardia cuando se ejecuta el bloque. |
| **Iniciar una política de guardia**  | A una política de guardia, que avisa siguiendo sus reglas de escalado y se repite como esté configurada. |

Los tres primeros avisan a la vez a todos los que nombran, y a nadie más después. Para un escalado, usa **Iniciar una política de guardia**.

Para avisar solo cuando algo se cumple, pon [If / Else](#conditions) delante del bloque y conéctale la salida que debe avisar. Con más de dos caminos, [Switch / Case](#switch-case) toma un camino para cada valor, y cada camino puede avisar a otra persona.

```mermaid title="Avisar a quien esté de guardia, pero solo en incidentes críticos"
flowchart TB
    trigger["Al crear Incidente"] -->|"Éxito"| check["Si / Si no"]
    check -->|"Sí"| page["Avisar a quien está de guardia"]
```

Al crear un flujo de trabajo, las plantillas de **Guardia** tienen este ya preparado, y otro que avisa según la gravedad con **Según / Caso**. El diálogo **Crear un flujo de trabajo** pregunta a quién avisa cada bloque de aviso de una plantilla, así que el flujo de trabajo se abre con eso ya elegido. Un bloque de aviso que añades en el Constructor dice **Haz clic para configurar** hasta que eliges a quién avisa.

| Ajuste | Qué hace |
| ------ | -------- |
| **Usuarios**, **Equipos**, **Programaciones de guardia** o **Políticas de guardia** | A quién avisar: cada bloque tiene el que corresponde a su nombre. Elige por nombre, o pulsa **{ }** al final de la fila para añadir un valor de un bloque anterior. Un valor puede contener un ID o varios y, en **Usuarios**, una dirección de correo. |
| **Motivo del aviso** | De qué trata el aviso: **Una alerta nueva**, **Un incidente** o **Una alerta**. Reconocer el aviso también lo reconoce. |
| **Título** y **Mensaje** | Para una alerta nueva. OneUptime crea una alerta con ellos, y se queda entre tus alertas como cualquier otra. |
| **ID del incidente** o **ID de la alerta** | Para un incidente o una alerta que ya existe, normalmente aquel con el que empezó el flujo de trabajo: `{{local.components.incident-on-create-1.returnValues.model._id}}`. |
| **Avisar como** | Para un incidente o una alerta que ya existe, en **Más campos**. Los **Respondedores** se hacen cargo. Los **Observadores** se mantienen informados mientras otros responden: confirmar su aviso solo indica que lo han visto, y el incidente o la alerta no se confirma. |
| **Gravedad** | Para una alerta nueva, en **Más campos**. Decide cuáles de las reglas de guardia de cada persona le avisan. Si se deja vacía, es la más grave del proyecto. |

Un bloque añadido a un flujo de trabajo que empieza con un incidente o una alerta ya está configurado para avisar sobre ese registro, así que solo pregunta a quién avisar.

**Éxito** se ejecuta en cuanto se avisa al menos a una persona, o se ha iniciado una política. **Error** se ejecuta cuando no se avisó a nadie, y el valor **Error** del bloque dice por qué, por ejemplo que no hay nadie de guardia en la programación. **Resumen** dice en una frase a quién se avisó y a quién se dejó fuera, lista para publicarla en un canal, y **Usuarios avisados** enumera a las personas avisadas.

A quien está ausente no se le avisa: se avisa en su lugar a quien su sustitución de usuario nombra para cubrirle. A quien una política de guardia u otro aviso ya está avisando por lo mismo no se le vuelve a avisar, y sigue figurando en **Usuarios avisados**: si ese aviso termina sin su respuesta, el aviso del bloque le avisa por su cuenta. Un aviso nombra como máximo 100 personas, equipos y programaciones. Consulta [Cómo se localiza a cada persona](/docs/on-call/escalation-rules#cómo-se-localiza-a-cada-persona).

Un aviso sin política de guardia detrás aparece junto a las ejecuciones de las políticas como **Aviso directo**: en los registros de guardia del incidente o de la alerta, en su feed y su canal de Slack o Microsoft Teams, y en los registros de cada persona avisada. Sigue abierto 30 minutos, y después mientras sigan saliendo avisos. Si para entonces nadie lo ha reconocido, termina sin avisar a nadie más.

> [!WARNING]
> **Ejecutar flujo de trabajo** avisa a personas de verdad, esté el flujo de trabajo activado o no, y **Ejecutar solo este paso** también. Ponte a ti mismo mientras pruebas.

## Custom Code

Ejecuta unas pocas líneas de JavaScript cuando los demás bloques no pueden hacer lo que necesitas. El bloque se llama **Ejecutar JavaScript personalizado**.

| Ajuste              | Qué hace                                                                                                                             |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **Código JavaScript** | Tu código. Lo que devuelva con `return` se convierte en el **Valor** del bloque. Puede usar `await`.                                |
| **Argumentos**       | Un objeto JSON de valores que pasar al código, que los lee como `args`. Pon aquí las variables y los valores de bloques anteriores; el propio código no puede leerlos. |

```json title="Argumentos"
{ "title": "{{local.components.incident-on-create-1.returnValues.model.title}}" }
```

```javascript title="Código JavaScript"
const words = args.title.split(" ");

return {
  shortTitle: words.slice(0, 5).join(" "),
  wordCount: words.length,
};
```

Un bloque posterior lee el título corto como `{{local.components.javascript-1.returnValues.returnValue.shortTitle}}`.

El código se ejecuta en un sandbox con `args`, `console.log` (que escribe en el registro de la ejecución), `axios` para solicitudes HTTP, `crypto` y `sleep`. No tiene sistema de archivos ni proceso, y sus solicitudes se someten a las mismas reglas de direcciones que el bloque API. Tiene 5 segundos por defecto; una instalación autoalojada lo cambia con `WORKFLOW_SCRIPT_TIMEOUT_IN_MS`. El lenguaje en sí está completo, salvo [lo que falta a propósito](/docs/monitor/custom-code-monitor#módulos-disponibles-en-el-script).

**Éxito** salta con el **Valor** devuelto, y **Error** cuando el código lanza una excepción o se queda sin tiempo, con el mensaje en **Error**. Para scripts más pesados, usa un [Runbook](/docs/runbooks/index) en su lugar.

## Check With JavaScript

Ejecuta unas líneas de JavaScript y toma **Sí** o **No** según lo que devuelvan: un bloque [Custom Code](#custom-code) y un [If / Else](#conditions) detrás, en un solo bloque. Úsalo cuando una sola comparación no basta para decidir, por ejemplo para leer lo que envió otra herramienta y saltarte lo que el flujo de trabajo debe dejar estar.

| Ajuste              | Qué hace |
| ------------------- | -------- |
| **Código JavaScript** | Tu código. `return true` toma **Sí**. Para pasar también valores, devuelve un objeto con `proceed: true`, los valores y un `reason`. |
| **Argumentos**       | Un objeto JSON de valores que pasar al código, que los lee como `args`, igual que en **Ejecutar JavaScript personalizado**. |

```javascript title="Código JavaScript"
if (args.environment !== "production") {
  return { proceed: false, reason: "Not production, so nothing was sent." };
}

return { proceed: true, title: args.title.toUpperCase() };
```

Solo `true`, o un objeto cuyo `proceed` sea `true`, toma **Sí**: cualquier otra cosa toma **No**, incluso un número o un texto. El bloque devuelve **Valor**, lo que devolvió el código, que un bloque posterior lee como `{{local.components.javascript-check-1.returnValues.returnValue.title}}`, y **Motivo**, el `reason` del código o lo que devolvió, en una frase, que la pestaña **Pasos** de la ejecución muestra junto a la salida tomada.

El código se ejecuta como lo ejecuta **Ejecutar JavaScript personalizado**: en el mismo sandbox, con los mismos `args`, `console.log` y `axios`, y con el mismo límite de tiempo. Cuando lanza una excepción o se queda sin tiempo, el bloque toma **Error**.

## JSON

Convierte entre texto y JSON, o combina dos objetos JSON.

| Bloque           | Recibe                                   | Devuelve                                                                                                   |
| ---------------- | ---------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **JSON a texto** | **JSON**, un objeto                      | **Texto**: el objeto como cadena. Útil cuando el bloque siguiente espera texto.                             |
| **Texto a JSON** | **Texto**, que puede ocupar varias líneas | **JSON**: el objeto analizado, para que puedas leer sus campos. Úsalo con JSON que llegó como texto.      |
| **Combinar JSON**   | **JSON 1** y **JSON 2**                  | **JSON**: un objeto con las claves de ambos. Cuando los dos tienen una clave, gana **JSON 2**.             |

**Texto a JSON** toma **Error** cuando el texto no es JSON. Una entrada que falte, o una entrada de **Combinar JSON** que no sea un objeto, detiene la ejecución.

## Conditions

Ramifica según una comparación. En el panel **Añadir componente**, este bloque se llama **Si / Si no**, en **Populares**. Para elegir entre más de dos caminos, usa [Switch / Case](#switch-case).

Sus ajustes se leen como una frase: **Si** *valor que comprobar* *comparación* *valor con el que comparar*, continúa por **Sí**, si no, por **No**. Debajo de los ajustes, la condición se lee en palabras, para que veas que dice lo que quieres. En el lienzo, el bloque también muestra su condición, por ejemplo *Si environment is equal to “production”*.

| Ajuste             | Qué hace                                                                                                                                 |
| ------------------ | ---------------------------------------------------------------------------------------------------------------------------------------- |
| **Valor que comprobar** | Normalmente un valor de un bloque anterior. Pulsa **{ }** en el cuadro para elegir uno, o escribe `{{`.                                   |
| **Comparación**     | Cómo comparar, en palabras. Las comparaciones aparecen más abajo.                                                                        |
| **Comparar con**   | Con qué comparar, escrito o elegido de la misma forma. **está vacío**, **no está vacío**, **es verdadero** e **es falso** no lo usan.         |
| **Comparar como**  | Plegado bajo la comparación: **Texto**, **Número** o **Verdadero / Falso**. Elige **Texto** para ordenar fechas escritas `2026-10-01`, o **Número** para que `200` y `200.0` sean iguales. |

Las comparaciones:

- **es igual a** e **no es igual a**;
- para texto: **contiene**, **no contiene**, **comienza con** y **termina con**;
- para números: **es mayor que**, **es mayor o igual que**, **es menor que** e **es menor o igual que**;
- **está vacío** y **no está vacío**, que comprueban si el valor está presente;
- **es verdadero** e **es falso**.

Las comparaciones de números comparan números y las de texto comparan texto, así que rara vez necesitas **Comparar como**. Cómo se comparan los valores:

- Como texto, las mayúsculas cuentan: `Error` no es `error`.
- Como números, un texto que no es un número cuenta como `0`. Los ajustes señalan un valor escrito así.
- Como verdadero o falso, solo `true` cuenta como verdadero.
- **está vacío** se cumple con la ausencia de valor, un texto en blanco, una lista o un objeto vacío, o un valor que el bloque anterior no tenía, como un campo que el webhook no envió. `0` y `false` son valores, así que no están vacíos.

**Sí** se ejecuta cuando se cumple la condición y **No** cuando no. Los bloques configurados antes de que los ajustes tuvieran estos nombres se ejecutan exactamente igual que antes. Ya no se ofrece una opción antigua: comparar un valor como **Nulo** o **Indefinido**, que ignoraba lo que contenía el valor. Un bloque que todavía la usa lo indica al abrirlo; elige **está vacío** para comprobar si falta un valor.

## Switch / Case

Toma uno de varios caminos según un valor. En el panel **Añadir componente**, este bloque se llama **Según / Caso**, en **Populares**.

Compara un valor con cada uno de sus casos por turno, desde arriba, y continúa por el primer caso que coincide, o por **Predeterminado** si ninguno coincide. Solo se ejecuta un camino: un valor que coincide con dos casos toma el primero.

| Ajuste             | Qué hace |
| ------------------ | -------- |
| **Valor que comprobar** | El valor con el que se compara cada caso, normalmente de un bloque anterior. Pulsa **{ }** en el cuadro para elegir uno, o escribe `{{`. |
| **Casos**          | Una comparación y un valor para cada camino, comprobados desde arriba. Pulsa **Añadir caso** para añadir otro, y arrastra un caso por su asa para moverlo. Un bloque admite como máximo 25 casos. |

Cada caso es una salida en el lienzo, con el nombre de su valor: un caso que pregunta **es igual a** `production` es la salida *production*, y uno que pregunta **es mayor que** `500` es *is greater than 500*. **Predeterminado** es siempre la última salida. Conecta cada salida a lo que deba ejecutarse a continuación.

Un caso coincide exactamente cuando un [If / Else](#conditions) con la misma comparación y el mismo valor tomaría **Sí**: las comparaciones son las mismas, y los valores se comparan de la misma forma. **Comparar como** está plegado bajo los casos, con una opción para cada caso.

Cuando quitas un caso que tiene una conexión, los ajustes indican a qué bloques llevaba, y **Restaurar** devuelve el caso. Al guardar se elimina la conexión junto con el caso. Las comprobaciones del Constructor señalan un caso sin nada conectado y un caso que nunca se toma porque uno de arriba pregunta lo mismo.

Una ejecución que toma una salida sin nada conectado, **Predeterminado** incluida, termina ahí sin error. La pestaña **Pasos** de la ejecución indica qué caso coincidió y por qué, por ejemplo *Case 2 matched: the value is equal to “staging”. Case 1 did not.*

## Sleep

Pausa la ejecución antes del bloque siguiente, para dar a otro sistema un momento para ponerse al día o para hacer un seguimiento más tarde.

**Días**, **Horas**, **Minutos** y **Segundos** se suman. La espera más larga es de 30 días: una más larga se recorta a 30 días, y el registro de la ejecución lo indica.

Mientras espera, la ejecución se aparta con el estado **Esperando** y se retoma cuando se cumple el tiempo, así que una espera larga no bloquea nada. Una ejecución cuyo flujo de trabajo se desactivó o se archivó mientras tanto se cancela al despertar. Una ejecución de prueba, iniciada mientras el flujo de trabajo estaba desactivado, no se cancela por estarlo.

## Log

Escribe un valor en el registro de la ejecución. No cambia nada más, lo que lo convierte en la forma más fácil de ver qué contenía un valor.

**Valor** es lo que escribir. Puede ocupar varias líneas e incluir valores de bloques anteriores, como `{{local.components.webhook-1.returnValues.request-body}}`. El bloque toma **Salida** cuando termina.

## Execute Workflow

Inicia otro flujo de trabajo del mismo proyecto. Tu flujo de trabajo continúa sin esperar a que el otro termine.

| Ajuste        | Qué hace                                                                                                                                  |
| ------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| **Flujo de trabajo**  | El flujo de trabajo que iniciar. Debe estar habilitado y, para recibir argumentos, tener un disparador **Manual**.                        |
| **Argumentos** | El JSON que pasar. El disparador Manual del otro flujo de trabajo pasa cada clave como un valor propio: con `{"customerId": "42"}`, lee `{{local.components.manual-1.returnValues.customerId}}`. |

**Salida** salta en cuanto el otro flujo de trabajo queda en cola. **Error** salta cuando no puede: no se encuentra, está desactivado o archivado, o iniciarlo crearía un bucle.

Úsalo para compartir lógica común: construye una vez un flujo de trabajo «publicar en el canal del incidente» e inícialo desde todos los flujos de trabajo que lo necesiten. Una cadena de flujos de trabajo que se inician unos a otros no puede volver sobre sí misma y tiene como máximo 10 niveles. Consulta [Configuración y seguridad](/docs/workflows/configuration#límite-al-llamar-a-otros-flujos-de-trabajo).

## Get Files From Markdown

Lee las imágenes que muestra el Markdown de un registro, como las capturas de pantalla que alguien pegó en la descripción de un incidente, en un campo personalizado de Markdown o en una nota, con el nombre, el tipo y los datos de cada imagen. Úselo para adjuntar las imágenes a un correo electrónico, de modo que aparezcan donde el Markdown las pone.

| Ajuste | Qué hace |
| --- | --- |
| **Tipo de registro** | El tipo de registro cuyo Markdown muestra las imágenes: un incidente, una nota pública o interna de un incidente, una alerta, un evento de mantenimiento y más. |
| **ID del registro** | El registro que se lee, normalmente el que inició el flujo de trabajo, como `{{local.components.incident-on-create-1.returnValues.model._id}}`. |

| Salida | Cuándo |
| --- | --- |
| **Éxito** | Se leyó el registro, muestre imágenes o no. |
| **Error** | No se pudo leer el registro: no existe, o el flujo de trabajo no puede leerlo. **Error** dice por qué. |

Devuelve:

- **Archivos**: cada imagen, en el orden en que la muestra el registro, con:
  - `name`: el nombre del archivo, tal como se subió;
  - `mimeType`: su tipo, como `image/png` o `image/jpeg`;
  - `sizeInBytes`: su tamaño en bytes;
  - `base64`: los datos de la imagen;
  - `contentId`: un ID para la imagen en un correo HTML (`<img src="cid:...">`), el mismo para la misma imagen sea cual sea el registro que la muestra;
  - `urls`: cada dirección con la que la muestra el Markdown;
  - `fields`: los campos que la muestran, como `description` o el nombre de un campo personalizado.
- **Recuento**: cuántas imágenes contiene **Archivos**.
- **Excluidos**: los archivos que muestra el Markdown y que no están en **Archivos**, cada uno con su `name`, sus `urls`, sus `fields`, un `reason` y un `message` que dice por qué.

**Archivos** contiene los datos de las imágenes, así que el registro de la ejecución lo oculta y muestra **Recuento** y **Excluidos** en su lugar. Un bloque posterior al que se le pasan las imágenes también las muestra ocultas, en lo que recibió y en lo que devolvió (vea [Ejecuciones](/docs/workflows/runs-and-logs#la-pestaña-pasos)).

### Qué imágenes entrega

El bloque lee el registro como lo hace un bloque Find One, como el flujo de trabajo: en el proyecto del flujo de trabajo, nunca un incidente, una alerta o un episodio privados, y solo lo que los permisos del flujo de trabajo le dejan leer. Un registro que no puede leer toma **Error**, igual que uno que no existe.

Solo entrega:

- imágenes que muestran los campos de Markdown del registro, como la descripción de un incidente, la causa raíz, el postmortem y las notas de remediación, y sus campos personalizados de Markdown. Un campo personalizado de texto no es Markdown, así que una dirección escrita en él no se lee;
- imágenes subidas al proyecto del propio registro. Una dirección copiada del registro de otro proyecto aparece en **Excluidos** como no encontrada;
- imágenes: PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF, HEIC e ICO, cada una comprobada por lo que contiene el archivo además de por su tipo. Un SVG puede llevar script, así que se excluye, igual que un archivo que solo dice ser una imagen;
- hasta 20 imágenes, y 10 MB en total. Lo que supera un límite aparece en **Excluidos**, con el motivo.

No puede listar archivos ni leer uno por su dirección: solo lee lo que muestra el registro.

### Ejemplo: imágenes incrustadas en un correo enviado con Microsoft Graph

Este flujo de trabajo envía cada incidente nuevo por correo con Microsoft Graph, con las capturas de pantalla de su descripción donde la descripción las pone.

:::steps
### Obtener un token para Microsoft Graph

Registre una aplicación en Microsoft Entra ID, dele el permiso de aplicación `Mail.Send` y conceda el consentimiento del administrador. Después cree una [variable OAuth 2.0](/docs/workflows/variables#variables-oauth-20-tokens-que-se-renuevan-solos) llamada `GRAPH_TOKEN` para Microsoft, con el tipo de concesión **Client Credentials** y el ámbito `https://graph.microsoft.com/.default`.

### Empezar con un incidente nuevo

Añada el disparador **Al crear Incidente** y pase su **Título** y su **Descripción**.

### Leer las imágenes del incidente

Añada **Obtener archivos del Markdown** después del disparador. Ponga **Tipo de registro** en **Incidente** y **ID del registro** en `{{local.components.incident-on-create-1.returnValues.model._id}}`.

### Montar el mensaje

Añada **Ejecutar JavaScript personalizado** a su salida **Éxito**, con estos **Argumentos**:

```json title="Argumentos"
{
  "subject": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}",
  "files": {{local.components.get-files-from-markdown-1.returnValues.files}}
}
```

El código hace que cada dirección de una imagen apunte a su adjunto (`cid:` y su `contentId`) y adjunta la imagen incrustada con el mismo ID:

```javascript title="Código JavaScript"
const escapeHtml = (text) =>
  text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");

// The description, a paragraph at a time.
let html = escapeHtml(args.description || "")
  .split(/\n{2,}/)
  .map((paragraph) => `<p>${paragraph}</p>`)
  .join("\n");

const attachments = [];

for (const file of args.files) {
  for (const url of file.urls) {
    html = html.split(url).join(`cid:${file.contentId}`);
  }

  attachments.push({
    "@odata.type": "#microsoft.graph.fileAttachment",
    name: file.name,
    contentType: file.mimeType,
    contentBytes: file.base64,
    contentId: file.contentId,
    isInline: true,
  });
}

// ![alt](cid:...) becomes an <img>, where the Markdown put the image.
html = html.replace(/!\[([^\]]*)\]\((cid:[^)\s]+)\)/g, '<img src="$2" alt="$1">');

return {
  message: {
    subject: args.subject,
    body: { contentType: "HTML", content: html },
    toRecipients: [{ emailAddress: { address: "oncall@example.com" } }],
    attachments: attachments,
  },
  saveToSentItems: false,
};
```

### Enviarlo con Microsoft Graph

Añada **Llamada a API POST (JSON)** a la salida **Éxito** del código:

| Ajuste | Valor |
| --- | --- |
| **URL** | `https://graph.microsoft.com/v1.0/users/alerts@example.com/sendMail` |
| **Encabezados de la solicitud** | `Authorization`: `Bearer {{global.variables.GRAPH_TOKEN}}` |
| **Cuerpo de la solicitud** | `{{local.components.javascript-1.returnValues.returnValue}}` |

Microsoft Graph responde `202 Accepted` y el bloque toma **Éxito**.
:::

Microsoft Graph acepta un adjunto de hasta 3 MB en un mensaje que se le envía así. Una imagen más grande necesita una sesión de carga, o un enlace en lugar de la imagen. Las imágenes de un registro también se pueden leer con una clave de API, fuera de un flujo de trabajo: vea [Imágenes en el Markdown de un registro](/docs/api-reference/api-reference#imágenes-en-el-markdown-de-un-registro).

## Get Attachments From Record

Lee los archivos que contiene un registro, con el nombre, el tipo y los datos de cada archivo: los adjuntos de una nota, los adjuntos del post mortem de un incidente, los adjuntos de un anuncio y los archivos de los campos personalizados **Archivo** y **Varios archivos** del registro. Úselo para adjuntarlos a un correo electrónico. Para adjuntar también las imágenes que muestra el Markdown de un registro, añada [Obtener archivos del Markdown](#get-files-from-markdown) para el mismo registro.

| Ajuste | Qué hace |
| --- | --- |
| **Tipo de registro** | El tipo de registro que contiene los archivos: un incidente, una nota interna o pública de un incidente, una alerta, un evento de mantenimiento y más. |
| **ID del registro** | El registro que se lee, normalmente el que inició el flujo de trabajo, como `{{local.components.incident-internal-note-on-create-1.returnValues.model._id}}`. |

| Salida | Cuándo |
| --- | --- |
| **Éxito** | Se leyó el registro, contenga archivos o no. |
| **Error** | No se pudo leer el registro: no existe, o el flujo de trabajo no puede leerlo. **Error** dice por qué. |

Devuelve:

- **Archivos**: cada archivo, primero los adjuntos del propio registro y luego sus campos personalizados de archivo en el orden en que se crearon, con:
  - `name`: el nombre del archivo, tal como se subió;
  - `mimeType`: su tipo, como `application/pdf` o `image/png`;
  - `sizeInBytes`: su tamaño en bytes;
  - `base64`: los datos del archivo;
  - `contentId`: un ID para el archivo en un correo, el mismo para el mismo archivo sea cual sea el registro que lo contiene;
  - `fields`: dónde lo tiene el registro: `attachments`, `postmortemAttachments` o el nombre de un campo personalizado.
- **Recuento**: cuántos archivos contiene **Archivos**.
- **Excluidos**: los archivos que contiene el registro y que no están en **Archivos**, cada uno con su `name`, sus `fields`, un `reason` y un `message` que dice por qué.

**Archivos** contiene los datos de los archivos, así que el registro de la ejecución lo oculta y muestra **Recuento** y **Excluidos** en su lugar, y un bloque posterior al que se le pasan los archivos también los muestra ocultos.

### Qué archivos entrega

El bloque lee el registro como lo hace un bloque Find One, como el flujo de trabajo: en el proyecto del flujo de trabajo, nunca un incidente, una alerta o un episodio privados, y solo lo que los permisos del flujo de trabajo le dejan leer. Un registro que no puede leer toma **Error**, igual que uno que no existe. Un rol de «Ejecutar como» que puede leer incidentes pero no sus notas internas no puede leer los adjuntos de una nota.

Solo entrega:

- archivos que el registro contiene ahora: sus propios adjuntos y los archivos de sus campos personalizados **Archivo** y **Varios archivos**. Un campo personalizado de texto no se lee. Para adjuntar los archivos de las notas de un incidente, lea cada nota: el bloque no lee los registros que dependen de otro;
- archivos del proyecto del propio registro. Un archivo de otro proyecto aparece en **Excluidos** como no encontrado;
- documentos, hojas de cálculo, presentaciones, imágenes, archivos de texto y de datos, archivos comprimidos y capturas de paquetes: los tipos de archivo que acepta un campo personalizado **Archivo**, cada uno comprobado por lo que contiene el archivo además de por su tipo. Un SVG puede llevar script, así que se excluye, igual que un archivo que solo dice ser lo que indica su tipo;
- hasta 20 archivos, y 10 MB en total, como hace **Obtener archivos del Markdown**. Lo que supera un límite aparece en **Excluidos**, con el motivo.

No puede listar archivos ni leer uno por su ID: solo lee lo que contiene el registro.

Para adjuntar los archivos al correo enviado con Microsoft Graph del [ejemplo anterior](#ejemplo-imágenes-incrustadas-en-un-correo-enviado-con-microsoft-graph), añada **Obtener adjuntos del registro** después de **Obtener archivos del Markdown**, añada `"attachments": {{local.components.get-attachments-from-record-1.returnValues.files}}` a los **Argumentos** del código y agregue cada uno con `isInline: false`:

```javascript title="Código JavaScript"
for (const file of args.attachments) {
  attachments.push({
    "@odata.type": "#microsoft.graph.fileAttachment",
    name: file.name,
    contentType: file.mimeType,
    contentBytes: file.base64,
    isInline: false,
  });
}
```

## Incidentes y alertas de otras herramientas

Mantén un incidente, o una alerta, por cada problema del que te avisa otra herramienta, emparejado por el ID propio que esa herramienta le da. **Incidente desde otra herramienta** y **Alerta desde otra herramienta** son la base de las plantillas de Zabbix, Huntress, Jira y Dynamics 365, y funcionan con cualquier herramienta que pueda llamar al [disparador Webhook](/docs/workflows/triggers#webhook) de un flujo de trabajo. En el panel **Añadir componente**, están en **Desde otras herramientas**.

Cada ejecución le pasa al bloque un evento: **Qué ocurrió**, y **ID externo**, el ID del problema en la herramienta. El bloque busca el registro que guarda ese ID y hace lo que dice **Qué ocurrió**:

| What Happened | Qué hace el bloque |
| ------------- | ------------------ |
| `open`, `problem`, `firing`, `triggered` o `created` | Abre un incidente, o crea una alerta, a partir de **Título**, **Descripción** y **Gravedad**, salvo que un registro ya guarde el ID. |
| `acknowledge` o `acknowledged` | Pasa el registro a tu primer estado reconocido, con **Nota** como motivo en su historial. |
| `resolve`, `resolved`, `recovery`, `ok` o `closed` | Pasa el registro a tu primer estado resuelto, con **Nota** como motivo en su historial. |
| `note`, `update` o `comment` | Añade **Nota** al registro como nota privada. |
| El nombre de uno de tus estados | Pasa el registro a ese estado. Escribe `state:` delante de un nombre que sea una de estas palabras, como `state: Open`. |

| Salida | Cuándo |
| ------ | ------ |
| **Abierto**, o **Creado** en el bloque de alertas | Abrió un registro nuevo. Conecta aquí un bloque de aviso, para que solo avise un problema nuevo. |
| **Actualizado** | Cambió el estado del registro, o añadió la nota. |
| **Sin cambios** | No había nada que hacer: ningún registro guarda el ID, el registro ya está en ese estado o más allá, o **Qué ocurrió** está vacío. |
| **Error** | No pudo leer ni cambiar el registro. Si no hay nada conectado aquí, la ejecución falla. |

Un registro solo avanza, y uno resuelto ya no se mueve, así que cuando las dos herramientas lo cambian, ninguna deshace lo que hizo la otra. Guarda el ID en un campo personalizado, `externalId` salvo que **Campo del ID externo** nombre otro, y solo se escribe ese campo, así que los demás campos personalizados del registro conservan su valor. Un ID que guarda un registro nunca se vuelve a abrir, aunque ese registro ya esté resuelto: usa un ID nuevo para cada problema, como lo es un ID de evento de Zabbix o un número de informe de Huntress. Para actuar en cambio sobre un registro por su propio ID, como hacen las plantillas de Jira con el ID que llevan las etiquetas de una incidencia, ponlo en **ID del incidente** o **ID de la alerta**.

**Gravedad** nombra una de tus gravedades por su nombre o su ID, sin distinguir mayúsculas, o por el lugar que ocupa entre ellas: `most severe`, `middle` o `least severe`. Así se reparten los niveles propios de una herramienta entre las gravedades que tú mismo nombraste. Si se deja vacío, o no nombra ninguna, es tu gravedad más alta, y el registro de la ejecución lo dice. Un incidente nuevo se mantiene fuera de tus páginas de estado, y sus suscriptores no reciben aviso, porque el texto de otra herramienta está escrito para los usuarios de esa herramienta: activa **Mostrar en páginas de estado** para mostrarlo.

En **Más campos**, **Motivo** es el motivo en el historial del registro cuando cambia de estado, y **Nota** se añade entonces a su lado como nota privada, para una herramienta que dice algo al reconocer o resolver. **Campos personalizados** da a un registro nuevo más campos personalizados, como un objeto JSON, **Etiquetas** los ID de sus etiquetas, separados por comas, y **Recursos afectados** los recursos de los que trata, como en **Crear Incidente (individual)**. **Nota en lugar de resolver** añade la nota y deja que tu equipo resuelva el registro. El bloque devuelve **Resumen**, lo que hizo en una frase, y el registro, así que un bloque posterior lee su ID como `{{local.components.incident-from-another-tool-1.returnValues.record._id}}`.

## Zabbix

Reconoce o cierra un problema en Zabbix, o añádele un mensaje, a través de la API de Zabbix. El bloque se llama **Actualizar problema de Zabbix**, y las [plantillas de Zabbix](/docs/integrations/zabbix) lo usan para devolver a Zabbix lo que pasa en OneUptime.

| Ajuste | Qué hace |
| ------ | -------- |
| **URL de Zabbix** | La dirección en la que abres Zabbix, como `https://zabbix.example.com`. Las solicitudes van a su `api_jsonrpc.php`. |
| **Token de API** | Un token de API de un usuario de Zabbix que pueda reconocer, comentar y cerrar problemas. Guárdalo en una variable secreta. |
| **ID del evento** | El ID de evento del problema, normalmente el que un incidente o una alerta guarda en sus campos personalizados. |
| **Qué hacer** | `acknowledge`, `close` o `message`. Si se deja vacío, Zabbix no se actualiza. |
| **Mensaje** | Lo que Zabbix guarda en el problema, como mucho 2048 caracteres: un mensaje más largo se recorta. |
| **Zabbix 6.0** | En **Más campos**. Zabbix 6.0 lee el token del cuerpo de la solicitud, no de su cabecera `Authorization`: actívalo para esa versión, y desactívalo al actualizar, porque Zabbix 7.2 y posteriores rechazan un token en el cuerpo. |

Para reconocer o cerrar, el bloque lee primero el problema. Un problema que Zabbix ya resolvió, o que ya reconoció cuando eso es todo lo que pides, se deja como está, y el bloque toma **Sin cambios**, igual que con un problema que Zabbix no tiene o que el usuario del token no puede ver. Un problema cuyo disparador no permite cerrar problemas a mano se reconoce en su lugar, y su mensaje dice que sigue abierto hasta que Zabbix vea que se recupera.

**Actualizado** salta cuando Zabbix aceptó la actualización, y **Error** cuando no se pudo llegar a Zabbix o la rechazó, con el motivo de Zabbix: Zabbix responde a una solicitud rechazada con un estado de éxito, así que el bloque lee lo que respondió Zabbix en lugar de su estado. Devuelve **Resumen**, lo que hizo en una frase.

## OpenStack

### Propose an OpenStack fix

Pide a una persona que apruebe un cambio en la nube OpenStack de la que trata una alerta o un incidente. Nunca hace el cambio. La corrección espera en la alerta o el incidente, y en los canales en los que publica, igual que una que propone OneUptime AI, sea cual sea el modo de corrección de la nube. Un flujo de trabajo no puede aprobar lo que propone.

No necesita ningún modelo de IA, y pasa por las mismas reglas que una corrección que propone OneUptime AI: la política de comandos, los destinos de escritura y los destinos protegidos del agente, y la lectura que hace el agente de lo que toca el cambio. No se propone la evacuación de un host que sigue activo, ni una que el agente no puede leer por completo.

| Ajuste | Qué hace |
| ------ | -------- |
| **ID de la alerta** | La alerta para la que es la corrección, normalmente el ID que devolvió tu disparador. Rellena este o **ID del incidente**, y la nube sale de aquello a lo que está vinculado el registro. |
| **ID del incidente** | El incidente para el que es la corrección, normalmente el ID que devolvió tu disparador. Rellena este o **ID de la alerta**. |
| **Comando** | El cambio que se propone, con la única grafía que acepta OneUptime. Consulta [los cambios que puede hacer una corrección](/docs/telemetry/openstack#correcciones). Puede usar valores de bloques anteriores, y se lee después de rellenarlos. |
| **Por qué** | Lo que lee primero la persona que lo aprueba. Si se deja vacío, indica qué flujo de trabajo lo pidió. |
| **ID de la nube OpenStack** | En **Más campos**. Solo para un registro vinculado a más de una nube, o a ninguna. |

Devuelve **ID de la sugerencia** (la corrección que espera aprobación), **Nivel** (Safe o Riskier, según lee OneUptime el comando) y **Ya en espera** (verdadero cuando el mismo cambio en esa nube ya estaba esperando, así que no se añadió un segundo).

**Éxito** salta cuando ya se ha preguntado a una persona, sin esperar su respuesta. **Error** salta cuando no se propuso nada, con el motivo en **Error**: el comando se rechaza, todavía no se permiten correcciones en esa nube, o los flujos de trabajo de un proyecto han propuesto 20 correcciones en la última hora.

La plantilla [Propose taking a failing OpenStack compute service out of scheduling](/docs/workflows/authoring) es un buen punto de partida.

## Componentes de datos de OneUptime

Para cada tipo de registro de OneUptime (monitores, incidentes, alertas, páginas de estado, políticas de guardia y muchos más), el panel **Añadir componente** tiene estos componentes: en **Recursos de OneUptime**, haz clic en el tipo de registro (**Explorar todos los recursos** tiene los que no se muestran), o busca por el nombre del tipo. Cada título se genera a partir del tipo de registro, así que el conjunto de Monitor dice:

| Componente               | Qué hace                                                                       |
| ------------------------ | ------------------------------------------------------------------------------ |
| **Buscar Monitor (individual)**     | Lee un registro que coincide con la consulta.                                  |
| **Buscar Monitores (múltiples)**   | Lee una lista de registros que coinciden con la consulta.                      |
| **Crear Monitor (individual)**   | Añade un registro a partir de un objeto JSON.                                  |
| **Crear Monitores (múltiples)** | Añade varios registros a partir de un array JSON.                              |
| **Actualizar Monitor (individual)**   | Aplica los datos que escribir a un registro coincidente.                       |
| **Actualizar Monitores (múltiples)** | Aplica los datos que escribir a los registros coincidentes, hasta **Límite**.   |
| **Eliminar Monitor (individual)**   | Elimina un registro coincidente.                                               |
| **Eliminar Monitores (múltiples)** | Elimina los registros coincidentes, hasta **Límite**.                           |

El mismo conjunto te da cuatro disparadores: **Al crear Monitor**, **Al actualizar Monitor**, **Al crear o actualizar Monitor** y **Al eliminar Monitor**. Consulta [Disparadores](/docs/workflows/triggers#disparadores-de-eventos-de-oneuptime).

Un tipo solo ofrece los componentes que permite su modelo. Un tipo de solo lectura tiene los dos componentes Find y nada más, así que, si no encuentras **Eliminar Monitor (individual)** en el panel, ese tipo no lo permite.

Así es como un flujo de trabajo lee y cambia los datos de OneUptime. Por ejemplo, un webhook de tu herramienta de CI puede usar **Crear Incidente (individual)** para abrir un incidente con los detalles del fallo.

Estos componentes actúan como Administrador del proyecto en el proyecto del flujo de trabajo: lo que un Administrador del proyecto no puede hacer, o lo que tu plan no incluye, se rechaza, y el registro de la ejecución dice por qué. Consulta [Qué pueden hacer los pasos de un flujo de trabajo](/docs/workflows/configuration#qué-pueden-hacer-los-pasos-de-un-flujo-de-trabajo).

### Declarar un incidente a partir de una plantilla

**Crear Incidente (individual)** puede declarar el incidente a partir de una de tus [plantillas de incidente](/docs/incidents/settings#plantillas-de-incidente): elígela en **Plantilla de incidente**, el primer ajuste del paso. La plantilla rellena todos los campos que **Objeto JSON** deja fuera — el título, la descripción, la gravedad, el estado inicial, los monitores y otros recursos, las políticas de guardia, las etiquetas, las páginas de estado y los campos personalizados — y sus propietarios pasan a ser los propietarios del incidente. Todo lo que definas en **Objeto JSON** prevalece sobre la plantilla, estado incluido, así que con una plantilla elegida **Objeto JSON** solo necesita lo que deba ser distinto, y puede quedar vacío.

El incidente guarda la plantilla de la que se declaró en `createdIncidentTemplateId`. Esa columna la define OneUptime: un paso que la envía en **Objeto JSON** se rechaza, y su registro de ejecución te remite a **Plantilla de incidente**. Una plantilla de otro proyecto, o una que se eliminó, hace que el paso tome su salida **Error**, y en un plan que no incluye plantillas de incidente el paso se rechaza indicando el plan que necesita. Consulta [Cómo se aplica una plantilla](/docs/incidents/settings#cómo-se-aplica-una-plantilla).

### Vincular los recursos de los que trata

**Crear Incidente (individual)** y **Crear Alerta (individual)** tienen un ajuste **Recursos afectados**: los hosts, dispositivos de red, clústeres, bases de datos o servicios de los que trata el registro, por nombre, dirección o ID, separados por comas — escritos a mano o tomados de un paso anterior, como el host que nombra una alerta llegada de otra herramienta. Cada entrada se busca en todos los tipos de recurso que puede contener el registro, como valor completo y sin distinguir mayúsculas: por nombre, un dispositivo de red también por la dirección en la que se sondea o por su nombre DNS, un host por el nombre que informa su agente o por una de sus direcciones IP, y un recurso en la nube por el ID de su proveedor. Cada recurso con el que coincide una entrada se vincula, junto a lo que ya vinculan **Objeto JSON** y la plantilla, hasta 50 a partir de las 25 primeras entradas.

Una entrada que no coincide con nada no detiene el paso: el registro se crea igualmente, y el registro de la ejecución indica qué vinculó cada entrada y cuáles no coincidieron con nada. Los recursos archivados no se vinculan. Los monitores no se buscan: nómbralos en **Objeto JSON** (`monitors` en un incidente, `monitorId` en una alerta), porque vincular un monitor a un incidente pausa su supervisión.

### Quién lo posee desde el principio

**Crear Incidente (individual)** y **Crear Alerta (individual)** tienen los ajustes **Usuarios propietarios** y **Equipos propietarios**: las personas y los equipos que poseen el registro desde que se crea. Elígelos, o tómalos de un paso anterior: el ID o la dirección de correo de un usuario, el ID de un equipo, varios separados por comas o una lista. Los propietarios del registro se enteran de que se creó alrededor de un minuto después de la creación, todos los que tenga para entonces: los elegidos aquí siempre están entre ellos, mientras que los que añade un paso posterior se lo pierden cuando ese paso se ejecuta más de un minuto después, y en su lugar se avisa a los Propietarios del proyecto.

El paso pregunta si puede añadirlos, como Administrador del proyecto en el proyecto del flujo de trabajo, antes de guardar el registro: los propietarios que no puede añadir hacen que se rechace la creación. Quien no es miembro del proyecto, o un equipo que no es del proyecto, se deja fuera, y el registro de la ejecución lo dice: el registro se crea igualmente. Los propietarios añadidos así no reciben el aviso de que los añadieron: el aviso de que se creó el registro es el que reciben.

## Trabajar con registros

Cada campo de un componente de datos se basa en los nombres de **columna** del propio registro: los mismos nombres que usa la API, no las etiquetas del formulario del panel. La columna de ID es `_id`. La forma `id` se acepta como alias en cualquier sitio donde puedas escribir un nombre de columna, pero `_id` es lo que devuelve un registro, así que es lo que debes leer a la salida:

```json
{ "_id": "00000000-0000-0000-0000-000000000000" }
```

**Consulta** decide sobre qué registros actúa el componente. Las claves son columnas y los valores, lo que debe coincidir:

```json
{ "monitorType": "Website", "isEnabled": true }
```

Una consulta siempre se limita al proyecto en el que se ejecuta el flujo de trabajo. No puedes llegar a los registros de otro proyecto, y no necesitas añadir tú mismo el proyecto a la consulta.

**Objeto JSON** en Create One, **Matriz JSON** en Create Many y **Datos (objeto JSON)** en los componentes Update llevan los campos que escribir, con las mismas claves:

```json
{ "name": "Checkout API", "monitorType": "Website" }
```

En los componentes Create, una clave que no es una columna se omite y el registro de la ejecución la nombra, así que míralo cuando un campo no llegue. Un Update con una clave así se rechaza, y el registro de la ejecución nombra la clave. **Campos que pasar**, en los componentes Find y en los disparadores, se elige de una lista; su **Editar como JSON** muestra las mismas claves de columna con valores `true`: `{"_id": true, "name": true}`. Los campos de un registro relacionado van bajo su clave, como en `{"monitor": {"name": true}}`: `{"monitor": true}` solo transmite su ID.

Los **Campos personalizados** son una sola columna, `customFields`, que guarda el valor de cada campo personalizado con el nombre del campo. Los componentes Update solo cambian los campos personalizados que nombras, y todos los demás conservan su valor:

```json
{ "customFields": { "Notification Count": 1 } }
```

define **Notification Count** y deja los demás campos personalizados del registro como estaban. Pon un campo personalizado a `null` para vaciarlo, o pon el propio `customFields` a `null` para vaciarlos todos. Dos flujos de trabajo que actualizan a la vez campos personalizados distintos del mismo registro se aplican los dos. Esto vale solo para los componentes Update: la API de OneUptime escribe `customFields` completo, así que una solicitud a ella debe llevar todos los campos personalizados que quieras conservar.

Cada campo personalizado del proyecto aparece como un campo propio dondequiera que un componente nombre los campos de un registro: en los campos que escribe un componente, con el control de su tipo y las opciones propias de un desplegable; en las condiciones de una consulta; en los valores que puede usar un paso posterior; y en los campos que vigila un disparador, para que un flujo de trabajo pueda ejecutarse cuando cambie un solo campo personalizado. Un campo personalizado de archivo se sube a un registro, así que es el único tipo que se queda en JSON.

Rara vez escribes estas claves tú mismo. En los ajustes del componente, **Añadir un campo** (o **Añadir una condición** en una consulta) muestra las columnas del modelo por su nombre, con el tipo de valor que admite cada una. Búscalas por nombre, por clave de columna o por lo que hace el campo, y pulsa **Intro** para añadir la mejor coincidencia. En una creación, aparecen primero los campos sin los que no se puede crear el registro, después los campos principales del modelo (los que rellena por ti si los omites) y después todo lo demás.

Un campo que apunta a otro registro, como la gravedad de un incidente, muestra los registros del proyecto por nombre: elige uno y su ID se escribe por ti. Una lista de registros, como las etiquetas de un incidente, funciona igual. Para usar en su lugar un valor de un paso anterior, pulsa `{ }` junto a la lista.

Los campos que OneUptime rellena por sí mismo no se ofrecen al escribir un registro: el `_id` del registro, **Creado en**, **Actualizado en**, **Creado por el usuario**, los slugs, los números de registro y los estados de notificación. Quién creó, archivó o resolvió un registro, y cuándo, nunca lo define un flujo de trabajo: un registro que crea un flujo de trabajo no tiene creador, un valor que un flujo de trabajo envía para uno de esos campos junto a otros campos se ignora, y un Update que no envía nada más falla con un mensaje que los nombra. Una actualización solo ofrece los campos que pueden cambiar después de que exista un registro. Una consulta sí ofrece el ID, las marcas de tiempo y **Creado por el usuario**, porque son útiles para filtrar. **Eliminado el** no se ofrece en ningún sitio: los registros se eliminan del todo, así que siempre está vacío.

**Omitir** y **Límite** son dos campos numéricos de Find Many, Update Many y Delete Many, en **Más campos**: `Skip: 0` con `Limit: 100` toma las cien primeras coincidencias. **Límite** vale `10` por defecto, y en Update Many y Delete Many limita cuántos registros se escriben de verdad, no solo cuántos se devuelven. Así que `Items Deleted: 10` significa que se eliminaron diez registros, no que coincidieran diez. Sube **Límite** cuando quieras cambiar más de diez.

Delete One y Delete Many por consulta nunca vacían un historial. En los eventos de estado de un monitor, y en los historiales de estados de incidentes, alertas, eventos de mantenimiento y episodios, nunca eliminan el estado actual de un registro, y conservan cada evento de estado de un monitor que cubre parte de los últimos 90 días, para que una página de estado nunca muestre un monitor en gris. El registro de la ejecución dice cuántos se conservaron. Para eliminar un evento concreto, consúltalo por su `_id`.

**Éxito** y **Error** indican si la consulta se ejecutó, no lo que encontró. Una consulta que no coincide con nada devuelve `0` y sale igualmente por **Éxito**: eso no es un fallo. Para ramificar según si algo coincidió, lee el recuento devuelto en un bloque **Si / Si no**.

## Siguientes pasos

:::cards
- [Variables](/docs/workflows/variables): Pasa valores entre bloques y mantén los secretos fuera de ellos.
- [Ejecuciones](/docs/workflows/runs-and-logs): Mira lo que cada bloque recibió y devolvió en una ejecución.
- [Configuración y seguridad](/docs/workflows/configuration): Límites, permisos y lo que pueden hacer los pasos.
:::
