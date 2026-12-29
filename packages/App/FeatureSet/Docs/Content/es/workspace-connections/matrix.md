# Matrix

Conecta OneUptime a cualquier servidor Matrix (Synapse, Dendrite, Conduit) y a ecosistemas Matrix soberanos como Element, Tchap y BwMessenger. Publica incidentes, alertas, episodios, mantenimientos programados, monitores, SLO y novedades de guardia en salas Matrix, crea salas privadas por incidente automáticamente, invita a los responsables y actúa sobre los incidentes directamente desde Matrix mediante comandos de bot o reacciones.

:::cards
- [Conectar Matrix](#conectar-matrix): Crea una cuenta de bot en tu servidor Matrix y conecta el proyecto.
- [Conectar tu propia cuenta](#conectar-tu-propia-cuenta-de-matrix): Vincula tu ID de usuario de Matrix para ejecutar comandos de bot en tu nombre.
- [Reglas de notificación](#reglas-de-notificación): Publica en salas existentes o crea una sala dedicada para cada incidente.
- [Comandos de bot y Appservice](#comandos-de-bot-y-appservice): Configura Synapse o Dendrite para `!ack`, `!resolve`, `!note` y reacciones con emoji.
- [Red, CA interna y E2EE](#red-ca-interna-y-e2ee): Red autoalojada, confianza en una CA propia y recomendaciones sobre el cifrado de salas.
:::

## Cómo funciona

```mermaid title="De un evento en OneUptime a una sala Matrix"
flowchart TB
    event["Se crea o cambia un<br/>incidente, alerta o evento"] --> rules{"Reglas de notificación<br/>cuyas condiciones coinciden"}
    rules -->|"Crear una sala<br/>para cada uno"| own["Sala privada de incidente<br/>con responsables invitados"]
    rules -->|"Publicar en salas existentes"| existing["Tus salas Matrix existentes"]
    own --> message["Mensaje formateado vía<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Un responsable envía !ack,<br/>!resolve, !note o reacciona"| change["Appservice envía el evento<br/>a OneUptime como ese usuario"]
```

Dos conexiones hacen que todo funcione:

- **La conexión del proyecto**, configurada una vez: un usuario bot dedicado de Matrix (por ejemplo `@oneuptime-bot:matrix.internal.gov`) cuyo token de acceso se guarda cifrado en reposo en el servidor de OneUptime. Publica mensajes, crea salas de incidentes e invita a los responsables mediante la API Cliente-Servidor estándar de Matrix (`/_matrix/client/v3`).
- **La conexión personal**: cada responsable vincula su ID de usuario de Matrix (`@alice:matrix.internal.gov`) mediante un enlace de verificación de un solo uso enviado por mensaje directo. Los comandos y reacciones entrantes se ejecutan con los propios permisos de proyecto de ese responsable en OneUptime.

## Antes de empezar

- **Un rol que pueda conectar el proyecto:** **Propietario del proyecto**, **Administrador del proyecto** o **Miembro del proyecto**. Para desconectar se requiere **Propietario del proyecto** o **Administrador del proyecto**.
- **Un servidor Matrix** (Synapse, Dendrite, Conduit o una instancia gestionada de Element, Tchap o BwMessenger) donde puedas crear una cuenta de bot dedicada y obtener su token de acceso.
- **Salas de incidentes sin cifrar** (recomendado para salas de incidentes gestionadas por bot) o un proxy de cifrado local como Pantalaimon si la política de tu servidor Matrix exige cifrado E2EE en todas las salas.

OneUptime se comunica directamente con tu servidor Matrix sin relés externos en la nube ni dependencias de terceros.

## Conectar Matrix

:::steps
### Crear una cuenta de bot dedicada en tu servidor

Registra un usuario bot dedicado en tu servidor Matrix (por ejemplo `@oneuptime-bot:matrix.internal.gov`) y genera para él un token de acceso de larga duración. No reutilices la cuenta personal de un usuario humano.

### Invitar al bot a las salas existentes

Invita al usuario bot a todas las salas Matrix existentes en las que OneUptime deba publicar. En las salas que OneUptime crea automáticamente por incidente o alerta, el bot ya es el creador de la sala y permanece dentro.

### Probar y conectar en OneUptime

Abre **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**. Haz clic en **Probar conexión** para validar tu URL de servidor (por ejemplo `https://matrix.internal.gov`) y el token de acceso del bot mediante `/_matrix/client/v3/account/whoami` sin guardar. Luego haz clic en **Conectar Matrix**, introduce la URL del servidor y el token de acceso del bot y, si quieres, despliega **Más campos** para configurar:

- **Visibilidad predeterminada de sala**: **Privada (solo con invitación)** (predeterminada) o **Público** para salas de incidentes automáticas.
- **URL del cliente web**: la URL web de tu Element, Tchap o BwMessenger (como `https://element.internal.gov`) para que los botones **Abrir en Matrix** abran las salas en tu propio cliente en lugar de `matrix.to`.
- **Token HS de Appservice**: el `hs_token` de tu registro Appservice de Matrix si quieres comandos de bot y reacciones con emoji entrantes.

Mientras no haya ningún espacio de trabajo conectado, la sección **Espacio de trabajo** de los menús Incidentes, Alertas, Mantenimiento programado, Monitores y Guardia contiene **Conectar un espacio de trabajo**, que también lleva aquí.

### Añadir una regla de notificación

Ve a **Incidentes** > **Espacio de trabajo** > **Matrix** (o Alertas, Monitores, Guardia, Mantenimiento programado, Eventos de seguridad o SLO) y crea una regla. La sección **Espacio de trabajo** solo lista los espacios de chat que tu proyecto ha conectado, así que **Matrix** aparece ahí en cuanto está conectado. Consulta [Reglas de notificación](#reglas-de-notificación).
:::

El token de acceso del bot y el `hs_token` de Appservice se almacenan cifrados solo en el servidor de OneUptime y nunca se devuelven al navegador.

## Conectar tu propia cuenta de Matrix

Para ejecutar comandos de bot (`!ack`, `!resolve`, `!note`) en tu nombre y dejar que OneUptime te invite a las salas de incidentes creadas automáticamente, vincula tu ID de usuario de Matrix:

:::steps
### Solicitar un enlace de verificación

Ve a **Ajustes de usuario** > **Espacio de trabajo** > **Matrix**, haz clic en **Conecta tu cuenta de Matrix** e introduce tu ID de usuario de Matrix completo (por ejemplo `@alice:matrix.internal.gov`).

### Abrir el enlace desde tus mensajes directos de Matrix

OneUptime te invita a una sala de mensajes directos y envía allí un enlace de verificación, cada enlace en una sala nueva. Ábrelo en el mismo navegador antes de 15 minutos.
:::

Cada enlace de verificación es de un solo uso, está vinculado a la sesión del navegador que lo solicitó y caduca tras 15 minutos. Nadie puede vincular la cuenta de Matrix de otra persona sin controlar a la vez la sesión de OneUptime y la cuenta de Matrix.

## Reglas de notificación

Las reglas de notificación de Matrix funcionan en los siete productos bajo **Espacio de trabajo** > **Matrix**: **Incidentes** (incluidos Episodios de incidente y Resúmenes), **Alertas** (incluidos Episodios de alerta y Resúmenes), **Mantenimiento programado**, **Monitores**, **Guardia**, **Eventos de seguridad** y **SLO**. Consulta [Reglas de notificación](/docs/workspace-connections/slack#reglas-de-notificación) para ver todos los detalles de las condiciones y las reglas.

- **Salas existentes**: escribe nombres de sala, alias (`#ops:matrix.internal.gov`) o IDs canónicos (`!roomid:matrix.internal.gov`) separados por comas.
- **Salas de incidentes automáticas**: OneUptime crea una sala Matrix por incidente, alerta, episodio o evento de mantenimiento con la visibilidad de sala predeterminada del proyecto (de forma predeterminada, privada y solo con invitación), invita a los responsables que han vinculado sus cuentas de Matrix y añade un botón **Abrir en Matrix** y una tarjeta de miembros **Sala de Matrix** en la página del registro.
- **Temas de sala**: una sala que OneUptime crea para un incidente, una alerta, un episodio o un evento de mantenimiento dice en su tema en qué punto está el registro, y cambia con él, como lo hace el tema de un canal de Slack: consulte [Temas de canal](/docs/workspace-connections/slack#temas-de-canal). Para dejar el tema a las personas, desactive **Mantener actualizado el tema del canal** en **Más campos**, en el paso **Destino** de la regla.
- **Descripciones largas**: el mensaje que anuncia un registro incluye su descripción entera. Para que las largas no lleguen a una sala, elija **Primeras líneas** o **Sin descripción** en **Descripción en los mensajes** de la regla: consulte [Descripciones en los mensajes](/docs/workspace-connections/slack#descripciones-en-los-mensajes).
- **Mensajes formateados**: OneUptime publica cada actualización tanto en texto plano (`body`) como en HTML saneado `org.matrix.custom.html` (`formatted_body`), neutralizando `@room` en títulos o descripciones de incidentes citados para que un texto no confiable nunca notifique a toda una sala.

## Comandos de bot y Appservice

Para permitir que los responsables reconozcan, resuelvan o comenten incidentes directamente desde salas Matrix, registra OneUptime como Application Service (Appservice) de Matrix en Synapse o Dendrite.

### Comandos y reacciones admitidos

En cualquier sala Matrix creada por o vinculada a un incidente, una alerta, un episodio de incidente o un episodio de alerta:

| Acción en Matrix | Efecto en OneUptime |
| --- | --- |
| `!ack` o `!acknowledge` | Reconoce el incidente, alerta o episodio vinculado como el remitente. |
| `!resolve` | Resuelve el incidente, alerta o episodio vinculado como el remitente. |
| `!note <message>` | Añade una nota interna privada al incidente, alerta o episodio vinculado. |
| `!help` | Publica la lista de comandos compatibles en la sala. |
| Reaccionar con 👀 o 👍 | Reconoce el incidente, alerta o episodio vinculado. |
| Reaccionar con ✅ | Resuelve el incidente, alerta o episodio vinculado. |

### Registro Appservice en Synapse

Genera un `as_token` y un `hs_token` aleatorios, guarda el archivo de registro en tu servidor Synapse e introduce el mismo `hs_token` en **Más campos** dentro de **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Referencia el archivo en el `homeserver.yaml` de Synapse bajo `app_service_config_files` y recarga Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime valida el `hs_token` de Appservice en cada petición `PUT /_matrix/app/v1/transactions/:txnId` con una comparación en tiempo constante, deduplica los IDs de transacción, ignora los eventos enviados por el propio bot para evitar bucles y aplica los permisos de proyecto del usuario de OneUptime vinculado al remitente antes de cambiar cualquier incidente o alerta.

## Red, CA interna y E2EE

- **Redes privadas y entornos aislados**: OneUptime se conecta directamente por HTTPS a tu servidor Matrix. En instalaciones autoalojadas que apuntan a servidores Matrix internos / RFC 1918, define `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` o añade el host de tu servidor Matrix a `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI corporativa interna / CA propia**: Si tu servidor Matrix usa certificados emitidos por una autoridad de certificación interna, configura `ssl.trustedCaBundle` en Helm o `NODE_EXTRA_CA_CERTS` en Docker Compose. El cliente Matrix saliente de OneUptime confía automáticamente en el paquete de CA que hayas configurado. Consulta [Instalación aislada](/docs/installation/air-gapped).
- **Cifrado de extremo a extremo (E2EE)**: La API Cliente-Servidor estándar de Matrix envía eventos `m.room.message` sin cifrar. Para las salas de incidentes, desactiva el cifrado de sala en las salas de incidentes creadas para OneUptime, de modo que el bot pueda leer y publicar de forma nativa sin gestionar claves de dispositivo. Si tu política de seguridad exige E2EE en todas las salas (por ejemplo, en espacios estrictos de Tchap o BwMessenger), coloca [Pantalaimon](https://github.com/matrix-org/pantalaimon) como proxy inverso compatible con E2EE entre OneUptime y tu servidor Matrix y apunta la **URL del servidor Matrix** de OneUptime a Pantalaimon.

## Solución de problemas

| Qué ocurre | Qué hacer |
| --- | --- |
| **Probar conexión** falla con `401` / `M_UNKNOWN_TOKEN` | Regenera el token de acceso del bot en tu servidor Matrix y vuelve a conectar en **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**. |
| Los envíos fallan con `403` / `M_FORBIDDEN` | Invita al usuario bot a la sala Matrix de destino, o verifica los niveles de permisos de la sala para que el bot tenga permiso para enviar eventos `m.room.message` e invitar usuarios. |
| Error de certificado TLS en servidor interno | Añade tu certificado CA interno a `ssl.trustedCaBundle` (Helm) o `NODE_EXTRA_CA_CERTS` (Docker Compose) y reinicia OneUptime. |
| Los comandos de bot (`!ack`, `!resolve`, `!note`) no responden | Verifica que la `url` y el `hs_token` de Appservice coincidan con **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**, asegúrate de que Synapse pueda alcanzar OneUptime por HTTPS y confirma que el responsable haya vinculado su ID de usuario de Matrix en **Ajustes de usuario** > **Espacio de trabajo** > **Matrix**. |
| Los mensajes no se pueden descifrar | Las salas de incidentes en las que el bot publica directamente deben estar sin cifrar, o el tráfico debe pasar por un daemon E2EE como Pantalaimon. |

## Próximos pasos

:::cards
- [Slack](/docs/workspace-connections/slack): Guía completa de las condiciones de las reglas de notificación del espacio de trabajo y de los resúmenes.
- [Mattermost](/docs/workspace-connections/mattermost): Referencia de integración de chat autoalojado.
- [Instalación aislada](/docs/installation/air-gapped): Ejecutar OneUptime sin conexión con PKI interna y registros privados.
:::
