# Matrix

Conecta OneUptime a cualquier servidor Matrix (Synapse, Dendrite, Conduit) y a ecosistemas soberanos como Element, Tchap y BwMessenger. Publica incidentes, alertas, episodios, mantenimientos programados, monitores, SLO y turnos de guardia en salas Matrix, crea salas privadas por incidente automáticamente y actúa mediante comandos de bot o reacciones.

:::cards
- [Conectar Matrix](#conectar-matrix): Crea una cuenta de bot en tu servidor Matrix y conecta el proyecto.
- [Conectar tu propia cuenta](#conectar-tu-propia-cuenta-de-matrix): Vincula tu ID de usuario Matrix para ejecutar comandos en tu nombre.
- [Reglas de notificación](#reglas-de-notificación): Publica en salas existentes o crea una sala dedicada para cada incidente.
- [Comandos de bot y Appservice](#comandos-de-bot-y-appservice): Configura Synapse o Dendrite para `!ack`, `!resolve`, `!note` y reacciones.
- [Red, CA interna y E2EE](#red-ca-interna-y-e2ee): Red autoalojada, confianza en CA interna y cifrado de salas.
:::

## Cómo funciona

```mermaid title="De un evento en OneUptime a una sala Matrix"
flowchart TB
    event["Se crea o cambia un<br/>incidente, alerta o evento"] --> rules{"Reglas de notificación<br/>que coinciden"}
    rules -->|"Crear una sala<br/>para cada uno"| own["Sala privada de incidente<br/>con responsables invitados"]
    rules -->|"Publicar en salas<br/>existentes"| existing["Tus salas Matrix existentes"]
    own --> message["Mensaje formateado vía<br/>API Cliente-Servidor v3"]
    existing --> message
    message -->|"Un responsable envía !ack,<br/>!resolve, !note o reacciona"| change["Appservice envía la acción<br/>a OneUptime como ese usuario"]
```

Dos conexiones hacen que todo funcione:

- **La conexión del proyecto**, configurada una vez: un bot dedicado de Matrix (por ejemplo `@oneuptime-bot:matrix.internal.gov`) cuyo token se guarda cifrado en reposo en OneUptime. Publica mensajes, crea salas e invita a los responsables mediante `/_matrix/client/v3`.
- **La conexión personal**: cada persona vincula su ID de Matrix (`@alice:matrix.internal.gov`) mediante un enlace de verificación de un solo uso enviado por mensaje directo. Los comandos y reacciones se ejecutan con sus propios permisos del proyecto.

## Antes de empezar

- **Rol necesario:** **Project Owner**, **Project Admin** o **Project Member**. Para desconectar se requiere **Project Owner** o **Project Admin**.
- **Un servidor Matrix** (Synapse, Dendrite, Conduit o una instancia de Element, Tchap o BwMessenger) donde puedas crear una cuenta bot y obtener su token de acceso.
- **Salas de incidentes sin cifrar** (recomendado para salas gestionadas por bot) o un proxy local como Pantalaimon si tu política exige cifrado E2EE en todas las salas.

OneUptime se comunica directamente con tu servidor Matrix sin relés en la nube ni dependencias externas.

## Conectar Matrix

:::steps
### Crear una cuenta de bot dedicada en tu servidor

Registra un usuario bot dedicado (por ejemplo `@oneuptime-bot:matrix.internal.gov`) y genera un token de acceso de larga duración. No reutilices una cuenta personal.

### Invitar al bot a las salas existentes

Invita al bot a todas las salas Matrix existentes en las que OneUptime deba publicar. En las salas creadas automáticamente, el bot ya es el creador y permanece dentro.

### Probar y conectar en OneUptime

Abre **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**. Haz clic en **Probar conexión** para validar tu URL de servidor (por ejemplo `https://matrix.internal.gov`) y el token mediante `/_matrix/client/v3/account/whoami` sin guardar. Luego haz clic en **Conectar Matrix**, introduce la URL y el token y despliega **Más campos** si deseas configurar:

- **Visibilidad predeterminada de sala**: **Privada (solo con invitación)** (predeterminada) o **Pública** para salas de incidentes automáticas.
- **URL del cliente web**: la URL web de Element, Tchap o BwMessenger (como `https://element.internal.gov`) para que **Abrir en Matrix** abra tu cliente en lugar de `matrix.to`.
- **Token HS de Appservice**: el `hs_token` de tu registro Appservice de Matrix para habilitar comandos y reacciones entrantes.

Mientras no haya ningún espacio de trabajo conectado, la sección **Espacio de trabajo** de los menús Incidentes, Alertas, Mantenimiento programado, Monitores y Guardia contiene **Conectar un espacio de trabajo**, que también lleva aquí.

### Añadir una regla de notificación

Ve a **Incidentes** > **Espacio de trabajo** > **Matrix** (o Alertas, Monitores, Guardia, Mantenimientos, Eventos de seguridad o SLO) y crea una regla. La sección **Espacio de trabajo** solo lista los espacios de chat que tu proyecto ha conectado, así que **Matrix** aparece ahí en cuanto está conectado. Consulta [Reglas de notificación](#reglas-de-notificación).
:::

El token del bot y el `hs_token` de Appservice se almacenan cifrados solo en el servidor de OneUptime y nunca se envían al navegador.

## Conectar tu propia cuenta de Matrix

Para ejecutar comandos (`!ack`, `!resolve`, `!note`) en tu nombre y recibir invitaciones automáticas a salas de incidentes, vincula tu ID de Matrix:

:::steps
### Solicitar un enlace de verificación

Ve a **Ajustes de usuario** > **Espacio de trabajo** > **Matrix**, haz clic en **Conecta tu cuenta de Matrix** e introduce tu ID completo (por ejemplo `@alice:matrix.internal.gov`).

### Abrir el enlace desde tus mensajes directos de Matrix

OneUptime envía un mensaje directo con un enlace de verificación. Ábrelo en el mismo navegador antes de 15 minutos.
:::

Cada enlace es de un solo uso, está vinculado a la sesión del navegador que lo solicitó y caduca tras 15 minutos. Nadie puede vincular la cuenta Matrix de otra persona.

## Reglas de notificación

Las reglas de Matrix funcionan en los siete productos bajo **Espacio de trabajo** > **Matrix**: **Incidentes**, **Alertas**, **Mantenimientos programados**, **Monitores**, **Guardia**, **Eventos de seguridad** y **SLO**. Consulta [Reglas de notificación](/docs/workspace-connections/slack#reglas-de-notificación).

- **Salas existentes**: escribe nombres de sala, alias (`#ops:matrix.internal.gov`) o IDs canónicos (`!roomid:matrix.internal.gov`) separados por comas.
- **Salas de incidentes automáticas**: OneUptime crea una sala por incidente, alerta, episodio o evento de mantenimiento con la visibilidad predeterminada, invita a los responsables vinculados y muestra **Abrir en Matrix** y la tarjeta **Sala de Matrix**.
- **Mensajes formateados**: OneUptime publica texto plano (`body`) y HTML saneado `org.matrix.custom.html` (`formatted_body`), neutralizando `@room` en títulos y descripciones citados.

## Comandos de bot y Appservice

Para permitir que el equipo reconozca, resuelva o comente incidentes desde salas Matrix, registra OneUptime como Application Service (Appservice) en Synapse o Dendrite.

### Comandos y reacciones admitidos

En cualquier sala Matrix vinculada a un incidente, alerta o episodio:

| Acción en Matrix | Efecto en OneUptime |
| --- | --- |
| `!ack` / `!acknowledge` | Reconoce el incidente, alerta o episodio vinculado como el remitente. |
| `!resolve` | Resuelve el incidente, alerta o episodio vinculado como el remitente. |
| `!note <message>` | Añade una nota interna privada al incidente, alerta o episodio vinculado. |
| `!help` | Publica la lista de comandos compatibles en la sala. |
| 👀 / 👍 | Reconoce el incidente, alerta o episodio vinculado. |
| ✅ | Resuelve el incidente, alerta o episodio vinculado. |

### Registro Appservice en Synapse

Genera un `as_token` y un `hs_token` aleatorios, guarda el archivo en tu servidor Synapse e introduce el mismo `hs_token` en **Más campos** dentro de **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**:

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

Referencia el archivo en `homeserver.yaml` bajo `app_service_config_files` y reinicia Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime valida el `hs_token` en tiempo constante en cada petición `PUT /_matrix/app/v1/transactions/:txnId`, deduplica los IDs de transacción, ignora los mensajes propios del bot y aplica los permisos del usuario vinculado.

## Red, CA interna y E2EE

- **Redes privadas y entornos aislados**: OneUptime se conecta directamente por HTTPS a tu servidor Matrix. Para direcciones RFC 1918 internas, define `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` o incluye el host en `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI corporativa interna / CA propia**: Si tu servidor usa certificados de una CA interna, configura `ssl.trustedCaBundle` en Helm o `NODE_EXTRA_CA_CERTS` en Docker Compose. Consulta [Instalación aislada](/docs/installation/air-gapped).
- **Cifrado de extremo a extremo (E2EE)**: La API estándar envía eventos `m.room.message` sin cifrar. Desactiva el cifrado en salas de incidentes gestionadas por el bot o coloca [Pantalaimon](https://github.com/matrix-org/pantalaimon) entre OneUptime y tu servidor Matrix.

## Solución de problemas

| Qué ocurre | Qué hacer |
| --- | --- |
| **Probar conexión** falla con `401` / `M_UNKNOWN_TOKEN` | Regenera el token del bot en tu servidor Matrix y vuelve a conectar en **Ajustes del proyecto** > **Espacio de trabajo** > **Matrix**. |
| Los envíos fallan con `403` / `M_FORBIDDEN` | Invita al bot a la sala de destino y verifica los niveles de permisos para enviar mensajes e invitar usuarios. |
| Error de certificado TLS en servidor interno | Añade tu certificado CA interno a `ssl.trustedCaBundle` (Helm) o `NODE_EXTRA_CA_CERTS` (Docker Compose) y reinicia OneUptime. |
| Los comandos (`!ack`, `!resolve`, `!note`) no responden | Verifica que `url` y `hs_token` coincidan, que Synapse alcance OneUptime por HTTPS y que el usuario haya vinculado su ID Matrix en **Ajustes de usuario** > **Espacio de trabajo** > **Matrix**. |
| Los mensajes no se pueden descifrar | Las salas de incidentes gestionadas directamente por el bot deben estar sin cifrar o usar un proxy E2EE como Pantalaimon. |

## Próximos pasos

:::cards
- [Slack](/docs/workspace-connections/slack): Guía completa de condiciones y resúmenes para reglas de espacio de trabajo.
- [Mattermost](/docs/workspace-connections/mattermost): Referencia de integración de chat autoalojado.
- [Instalación aislada](/docs/installation/air-gapped): Ejecutar OneUptime sin conexión con PKI interna y registros privados.
:::
