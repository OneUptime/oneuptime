# Microsoft Teams

Conecta OneUptime con Microsoft Teams para publicar en tus canales y chats los incidentes, alertas, episodios, mantenimientos programados, monitores y novedades de guardia, dar a cada incidente un canal propio y dejar que los respondedores actúen desde Teams: reconocer, resolver, añadir notas, avisar a la guardia, declarar incidentes y preguntar a OneUptime AI.

:::cards
- [Conectar Microsoft Teams](#conectar-microsoft-teams): El consentimiento de administrador, tu inicio de sesión y la app en cada equipo.
- [Pedir a todos que conecten su cuenta](#pedir-a-todos-que-conecten-su-cuenta): Escribe de una sola vez a todos los miembros que aún no han conectado su cuenta.
- [Reglas de notificación](#reglas-de-notificación): Decide qué eventos se publican dónde, y cuáles tienen un canal propio.
- [Hablar con el bot de OneUptime](#hablar-con-el-bot-de-oneuptime): Comandos, preguntas y formularios en un chat con el bot.
- [Etiquetas de guardia](#etiquetas-de-guardia): Mantén la etiqueta de un equipo igual a quienes están de guardia, y avísala.
- [Actuar sobre incidentes, alertas y eventos desde Microsoft Teams](#actuar-sobre-incidentes-alertas-y-eventos-desde-microsoft-teams): Los botones de las tarjetas de OneUptime.
:::

## Cómo funciona

```mermaid title="De un evento en OneUptime a una tarjeta en Microsoft Teams"
flowchart TB
    event["Un incidente, una alerta o un evento<br/>se crea o cambia"] --> rules{"Reglas de notificación<br/>cuyas condiciones coinciden"}
    rules -->|"Un canal<br/>para cada uno"| own["Un canal propio<br/>en el equipo que elijas"]
    rules -->|"Publicar en un canal<br/>o chat existente"| existing["Tus canales y chats"]
    own --> card["Una tarjeta con botones"]
    existing --> card
    card -->|"Un respondedor pulsa uno"| change["El cambio se hace en OneUptime,<br/>como esa persona"]
```

Tres cosas lo hacen posible:

- **La conexión del proyecto**, hecha una vez: un administrador de Microsoft 365 da su consentimiento a la app de OneUptime para tu organización.
- **La app de OneUptime en cada equipo** en el que quieras notificaciones. Microsoft solo deja publicar al bot en un equipo al que se ha añadido.
- **La conexión propia de cada persona**: su cuenta de Microsoft Teams vinculada a su cuenta de OneUptime. Los botones, los comandos y las reacciones actúan como esa persona, con sus permisos en el proyecto.

Una organización de Microsoft 365 puede estar conectada a más de un proyecto, como producción y staging. El botón de una tarjeta actúa en el proyecto para el que se envió la tarjeta, como el proyecto del incidente al que se refiere. Un mensaje al bot actúa en el proyecto del canal en el que se envía, como el canal de un incidente, o si no, en el único proyecto en el que está conectada la cuenta de Microsoft Teams de quien lo envía. Cuando nada lo indica, el bot le pregunta a esa persona a qué proyecto se refiere, con un botón para cada proyecto en el que está, y continúa allí en cuanto elige. En una conversación con OneUptime AI, su elección se mantiene para las preguntas de seguimiento hasta que pasa una hora sin ninguna, y sus respuestas dicen de qué proyecto son. Dentro de esa hora, **Ask in another project** vuelve a hacer la última pregunta de esa persona en otro de sus proyectos: enseguida si solo tiene otro, o después de preguntarle en cuál. En un chat personal, el bot lo ofrece como un botón junto al cuadro de redacción.

## Antes de empezar

- **Un rol que pueda conectar el proyecto:** **Propietario del proyecto**, **Administrador del proyecto** o **Miembro del proyecto**. Desinstalar requiere **Propietario del proyecto** o **Administrador del proyecto**.
- **Un administrador de Microsoft 365** que dé el consentimiento de administrador, una vez para toda la organización.
- **El plan Growth en OneUptime Cloud** para las reglas de notificación y los resúmenes. Consulta [Reglas de notificación por debajo del plan Growth](#reglas-de-notificación-por-debajo-del-plan-growth).
- **En un servidor autoalojado,** antes un bot de Teams configurado para él. Consulta [Integración con Microsoft Teams](/docs/self-hosted/microsoft-teams-integration).

## Conectar Microsoft Teams

:::steps
### Dar el consentimiento de administrador

Ve a **Ajustes del proyecto** > **Espacio de trabajo** > **Microsoft Teams** y haz clic en **Conceder consentimiento de administrador**. Un administrador de Microsoft 365 inicia sesión y autoriza la app de OneUptime para la organización. Luego la tarjeta dice **Consentimiento del administrador completado** y nombra la organización, por ejemplo Contoso (contoso.onmicrosoft.com). Mientras no haya ningún espacio de trabajo conectado, la sección **Espacio de trabajo** de los menús Incidentes, Alertas, Mantenimiento programado, Monitores y Guardia contiene **Conectar un espacio de trabajo**, que también lleva aquí.

### Conectar tu cuenta

Haz clic en **Conectar con Microsoft Teams** e inicia sesión con tu cuenta profesional. OneUptime lee los equipos de tu organización; **Ver equipos** los lista.

### Añadir la app de OneUptime a cada equipo (obligatorio)

Conectar tu cuenta no basta por sí solo. Microsoft solo deja publicar al bot de OneUptime en un equipo al que se ha añadido, así que haz esto para cada equipo en el que quieras notificaciones:

- En Microsoft Teams, haz clic en "..." junto al **nombre del equipo** (no el nombre del canal).
- Elige **Manage team** > **Apps** > **More apps**, busca **OneUptime** y haz clic en **Add**.

En OneUptime Cloud, **Abrir la tienda de Teams** abre la app en la Microsoft Teams Store, donde **Add to a team** hace lo mismo. En un servidor autoalojado, instala en su lugar el paquete de **Descargar zip del manifiesto de la aplicación**: solo ese lleva el bot de tu servidor. Si una notificación de prueba indica que la app de OneUptime no está instalada en el equipo, este es el paso que faltó.

### Conectar a todos los demás

Cada persona vincula su propia cuenta de Microsoft Teams en **Ajustes de usuario** > **Espacio de trabajo** > **Microsoft Teams** con **Connect my account with Microsoft Teams**, para actuar sobre los incidentes y recibir mensajes directos como ella misma. Esa sección aparece en cuanto el proyecto está conectado a Microsoft Teams. Para incluir a todo un equipo de una vez, consulta [Pedir a todos que conecten su cuenta](#pedir-a-todos-que-conecten-su-cuenta).

### Añadir una regla de notificación

Ve a **Incidentes** > **Espacio de trabajo** > **Microsoft Teams**. La sección **Espacio de trabajo** solo lista los espacios de chat que tu proyecto ha conectado, así que **Microsoft Teams** aparece ahí en cuanto está conectado. Crea una regla, por ejemplo una que publique en un canal de Teams cuando se crea un incidente, y luego haz clic en **Probar regla** en su fila.
:::

> [!NOTE]
> Instalar OneUptime para ti, o añadirlo a un chat, es otra instalación y no le permite publicar en los canales de un equipo. Los **canales privados** necesitan la app añadida al propio canal: abre el canal > "..." > **Manage channel** > **Apps** > **Add an app**. Los **canales compartidos** no pueden recibir notificaciones: Microsoft Teams no admite bots en canales compartidos.

## Pedir a todos que conecten su cuenta

Nadie puede conectar la cuenta de Microsoft Teams de otra persona, ni siquiera un administrador: cada uno inicia sesión con la suya. Para incluir a todo un equipo, un **Propietario del proyecto** o **Administrador del proyecto** pide a todos a la vez que conecten su cuenta, en **Ajustes del proyecto** > **Espacio de trabajo** > **Microsoft Teams**. La tarjeta **Members' Microsoft Teams accounts** dice cuántos miembros han conectado su cuenta. Con **Ask everyone to connect**, el bot de OneUptime envía un mensaje a cada miembro que aún no lo ha hecho, con un botón **Connect Microsoft Teams account** que conecta su cuenta con un clic.

- **Quién recibe un mensaje.** Cada miembro del proyecto que no ha conectado su cuenta de Microsoft Teams y está en un equipo al que se ha añadido la app de OneUptime, encontrado allí por su dirección de correo electrónico o su nombre principal de usuario. A quien ya se le pidió en las últimas 24 horas no se le vuelve a pedir, así que volver a pedirlo al día siguiente solo se lo recuerda a quienes aún no han conectado su cuenta.
- **Qué dice la tarjeta.** Cuánto han avanzado los mensajes mientras se envían, y después quién lo pidió y cuántos miembros recibieron un mensaje. Los miembros que OneUptime no encontró aparecen con su nombre en la tarjeta: añade la app a su equipo, o pídeles que conecten su cuenta ellos mismos en **Ajustes de usuario** > **Espacio de trabajo** > **Microsoft Teams**.
- **Qué conecta el botón.** La cuenta de Microsoft Teams de quien lo pulsa e inicia sesión, a su propia cuenta de OneUptime. Un mensaje reenviado a otra persona no conecta nada a la cuenta del miembro al que iba dirigido.

## Reglas de notificación

Una regla de notificación indica qué eventos se publican en Microsoft Teams, y dónde. Cada producto tiene sus propias reglas, en **Espacio de trabajo** > **Microsoft Teams** de su menú:

| Producto | Pestañas de su página **Microsoft Teams** |
| --- | --- |
| **Incidentes** | **Incidentes**, **Episodios de incidente**, **Resumen** |
| **Alertas** | **Alertas**, **Episodios de alerta**, **Resumen** |
| **Mantenimiento programado** | Una lista de reglas |
| **Monitores** | Una lista de reglas |
| **Guardia** | Una lista de reglas |
| **SLO** | Una lista de reglas |

Crear una regla recorre hasta cinco pasos:

| Paso | Lo que defines |
| --- | --- |
| **Básico** | **Nombre de la regla** y **Descripción de la regla**. |
| **Condiciones** | A qué eventos se aplica la regla, por ejemplo por gravedad, estado, etiqueta, monitor o palabras del título. Se comprueban al crear un evento y de nuevo con cada actualización que OneUptime publica sobre él, así que una regla para incidentes reconocidos actúa cuando se reconoce un incidente. Una regla nueva se aplica a todos los eventos, por ejemplo **Todos los incidentes**. Para acotarla, elige **Solo los incidentes que cumplen las condiciones** y añade las condiciones. Con dos o más, **Condición de coincidencia** indica si deben coincidir todas o basta con una. |
| **Destino** | Dónde publica: en un canal existente de un equipo que elijas, en los chats que elijas, en un canal para cada incidente (o alerta, episodio, evento, monitor o política de guardia) creado en un equipo que elijas, o en varios de ellos a la vez. Bajo el paso, **Qué hace esta regla** lo dice en frases, como la tarjeta de la regla. |
| **Actualizaciones** | Solo incidentes, alertas, episodios, eventos de mantenimiento, políticas de guardia y casos de seguridad: qué actualizaciones publica la regla después del primer mensaje del registro. **Todas las actualizaciones** las publica todas, y una regla nueva empieza con ella, salvo la de una política de guardia. **Solo actualizaciones clave** publica las que más importan, que el paso enumera para cada tipo de registro: para un incidente, su resolución o reapertura, los cambios de gravedad, las notas públicas y el post mortem; para una política de guardia, quién está de guardia ahora y cuándo no hay nadie, con la que empieza una regla nueva de política de guardia; para un caso de seguridad, los casos nuevos y de mayor prioridad, las aprobaciones pendientes, los objetivos de respuesta y los casos que OneUptime AI deriva a personas. **Elegir actualizaciones** te deja marcarlas una a una, entre ellas los cambios de campos personalizados de un incidente o una alerta y los recordatorios de que un registro sigue abierto. Elijas lo que elijas, la regla publica el primer mensaje del registro, y una videollamada cuando empieza. Un caso de seguridad no tiene primer mensaje: su regla publica solo los avisos que elige. Consulta [Mensajes de guardia](#mensajes-de-guardia). |
| **Videollamada** | Solo incidentes y alertas: iniciar una llamada para cada uno. Consulta [Videollamadas](/docs/workspace-connections/video-calls). |

Cada condición se lee como una frase: el campo, cómo se compara y el valor. Los valores para elegir vienen de las listas del propio proyecto, como sus estados, gravedades, etiquetas y monitores. Una regla de guardia elige sus políticas en **Política de guardia**, que sigue coincidiendo con una política aunque se le cambie el nombre, mientras que **Nombre de la política de guardia** busca palabras en el nombre de una política. Cada tipo de evento que tiene propietarios tiene una condición de propietario, como **Propietario del incidente**: elige personas y equipos, y coincide con las personas y los equipos registrados como propietarios del evento. Pertenecer a un equipo propietario del evento no cuenta. Un nuevo incidente, alerta, episodio, evento de mantenimiento, monitor o política de guardia se compara con los propietarios y las etiquetas con los que se crea, los añada quien los añada — su formulario, sus reglas de propietario y de etiquetas, la persona que lo creó, su monitor o la regla de agrupación que lo abrió —, así que su mensaje de creación llega a los canales que nombra una regla así, y lo que se diga de él mientras tanto sigue a ese mensaje. Un propietario añadido más tarde hace que la regla coincida a partir de esa actualización, y una regla que crea canales crea el canal entonces. Un valor archivado, como una gravedad o una política de guardia, no se ofrece para una condición nueva. Una regla que ya tiene uno lo conserva, marcado como **Archivado**, y sigue coincidiendo con los eventos que lo tienen. Un valor que el proyecto ya no tiene, como una gravedad o una política eliminada, o una persona que se fue, se queda en la condición: la tarjeta de la regla y su paso **Condiciones** muestran **Ya no está en este proyecto**, y puedes quitarlo allí. Bajo una condición **Nombre de la política de guardia**, el paso indica con qué políticas coinciden ahora sus palabras, y **Usar «Política de guardia» en su lugar** la convierte en una condición **Política de guardia** con esas políticas, que las sigue encontrando después de cambiarles el nombre.

Una regla de SLO publica los cambios de la política de presupuesto de errores de un SLO: cuando el SLO entra en un nivel, se recupera a uno menos grave o sale de todos los niveles, y cuando sus despliegues se congelan o se vuelven a permitir. Solo publica en canales y chats existentes, ya que un SLO no tiene canal propio. Consulta [Publica en Slack, Microsoft Teams, Mattermost y Matrix](/docs/slo/error-budget-policy#publica-en-slack-microsoft-teams-mattermost-y-matrix).

Un canal que crea la regla lleva el nombre de su registro: el incidente INC-42 recibe `inc-42`, la alerta ALT-7 recibe `alt-7` y, en un proyecto sin prefijos de número, el incidente 42 recibe `incident-42`. El texto de **Prefijo del nombre del canal** va delante, así que `prod-` da `prod-inc-42`, y el formulario muestra el nombre mientras escribes. En un evento de mantenimiento, el prefijo sustituye a su prefijo de número: SM-5 recibe `sm-5`, y `maint-` da `maint-5`. OneUptime conserva letras, números, espacios, `-` y `_`, hasta los 50 caracteres que admite Microsoft Teams. Si el equipo ya tiene un canal con ese nombre, como el de otro proyecto o uno eliminado en los últimos 30 días, OneUptime añade `-2`, `-3` y así sucesivamente.

Una regla crea su canal la primera vez que un evento la cumple: al crear el evento, o más tarde, cuando una actualización hace que la cumpla mientras sigue abierto. Una regla para incidentes reconocidos crea el canal cuando se reconoce el incidente. Microsoft Teams muestra los canales de un equipo a todos sus miembros, así que OneUptime no añade a nadie a un canal uno por uno: todos los miembros del equipo que elijas pueden abrirlo, como dice el formulario de la regla bajo **Quién se une al canal**. Un incidente, una alerta o un episodio privado recibe un canal privado, que solo ven sus miembros; añade personas en Microsoft Teams.

Para incluir a quien esté de guardia, elige sus programaciones de guardia bajo **Mencionar a quien esté de guardia**. Cuando se crea el canal, OneUptime publica en él un mensaje, justo después del primero del registro, que menciona con @ a quienes están de guardia en esas programaciones, para que Microsoft Teams les envíe una notificación. No se avisa a nadie. OneUptime encuentra a cada persona del equipo por la cuenta de Microsoft Teams que esa persona conectó a OneUptime, o si no, por su dirección de correo electrónico. Quien no está en el equipo no puede abrir sus canales, así que se le nombra en el mensaje en su lugar, con el motivo. En un canal privado, solo sus miembros pueden abrirlo, así que añade a las personas de guardia en Microsoft Teams.

Cada actualización posterior del registro — un cambio de estado, una nota, un nuevo propietario — se publica en sus canales, y en los canales y chats existentes que nombran sus reglas mientras se cumplan sus condiciones, cuando una regla que publica allí la elige en su paso **Actualizaciones**. La excepción son las alertas y los incidentes que mueve su episodio, y las alertas que mueve el incidente al que están vinculadas: su cambio de estado solo se publica en su propio canal, si tienen uno, y el episodio o el incidente dice en un solo mensaje cuántos se movieron. Un canal en el que publican tus reglas y que se entera de ellos, pero no del episodio o del incidente, los recibe una sola vez, en un mensaje que los nombra. OneUptime no puede archivar un canal de Microsoft Teams, así que el canal de una regla se queda cuando su registro termina; archívalo o elimínalo en Microsoft Teams.

Un incidente, una alerta, un episodio o un evento de mantenimiento con un canal propio tiene **Abrir en Microsoft Teams** en la cabecera de su página en OneUptime, junto a sus botones de estado. Abre ese canal en una pestaña nueva, en la aplicación de Microsoft Teams o en el navegador. Un registro con dos canales propios los lista a ambos bajo el botón. Un registro con canales tanto en Slack como en Microsoft Teams tiene en su lugar un único botón **Abrir canal**, que los lista todos. Los canales y chats existentes en los que publican tus reglas no se ofrecen.

La página del registro también tiene una tarjeta **Canal de Microsoft Teams**, que dice quién puede abrir el canal: todos los del equipo o, en un canal privado, sus miembros, a quienes añaden sus propietarios en Microsoft Teams. OneUptime no cambia quién está en un canal de Microsoft Teams. En un canal de Slack, la tarjeta muestra quién está en él y añade personas: consulta [Quién está en el canal de un registro](/docs/workspace-connections/slack#quién-está-en-el-canal-de-un-registro).

Los canales y chats siguen siendo legibles: cada evento se publica una vez, y el primer estado de un registro va en la tarjeta que anuncia el registro, no en una tarjeta aparte. Una ejecución de una política de guardia es una sola tarjeta que se edita a medida que la ejecución escala: a quién se avisó, cuántas veces y cómo, a quién no y por qué, y quién lo reconoció. Solo se publica una tarjeta nueva cuando alguien tiene que actuar: una regla de escalado no llegó a nadie, o la ejecución terminó sin que nadie lo reconociera. Que se avisó a los propietarios del registro o a los suscriptores de la página de estado queda en su feed en OneUptime.

La tarjeta que anuncia un incidente, una alerta, un episodio o un evento de mantenimiento también dice, encima de sus botones, quién se ocupa de él: quién es su propietario y, en un incidente, quién tiene cada rol de incidente, las alertas vinculadas a él y la regla de incidentes de alertas que lo declaró. Se edita cuando cambia alguno de ellos. Lo que el registro tiene al empezar se dice ahí, no otra vez en tarjetas aparte: un incidente declarado a partir de una alerta, con una regla de propietario y un Incident Commander, es una sola tarjeta en su canal o chat, no una para la alerta, otra para los propietarios y otra para el rol. Un rol, un propietario o una alerta que llega después se publica como una actualización. El feed del registro en OneUptime guarda una entrada de cada uno.

La tarjeta que anuncia un registro incluye su descripción entera. Para que las largas no lleguen a un canal o a un chat, elija **Primeras líneas** o **Sin descripción** en **Descripción en los mensajes** de la regla: consulte [Descripciones en los mensajes](/docs/workspace-connections/slack#descripciones-en-los-mensajes).

**Ajustes del proyecto** > **Espacio de trabajo** > **Microsoft Teams** lista los canales que OneUptime ve en tus equipos, y los chats a los que se ha añadido, con **Enviar prueba** junto a cada uno. Un chat aparece en cuanto se añade a él la app de OneUptime en Microsoft Teams; **Actualizar chats** recoge los chats nuevos y sus nombres actuales.

Una regla de notificación puede pertenecer a equipos. **Equipos responsables**, en **Más campos**, la reserva a los equipos que elija: solo sus miembros y los Administradores del proyecto pueden editarla o eliminarla, y todos los demás que ven las reglas la ven en modo de solo lectura. Consulte [Reglas que pertenecen a equipos](/docs/permissions/index#reglas-que-pertenecen-a-equipos).

### Mensajes de guardia

En cada relevo, los canales y chats de una política de guardia se enteran de quién está de guardia, en una línea:

> 📞 @Ana Lee is now on call for Payments until Sat, Nov 14, 2026 at 5:50 PM, then @Bob Diaz.

Payments enlaza a la política en OneUptime. A una persona se la nombra por su nombre de Microsoft Teams cuando ha conectado su cuenta de Microsoft Teams a OneUptime, y por su nombre en OneUptime hasta entonces, en cada línea de guardia. A alguien invitado que aún no se ha unido al proyecto se le nombra por el nombre escrito con su invitación, nunca por su dirección de correo. A quien no tiene nombre en OneUptime se le nombra por la parte de su dirección de correo anterior a la @. Las horas se muestran en la zona horaria de cada lector. El paso **Actualizaciones** de una regla elige qué mensajes de guardia publica, como en Slack, y una regla nueva empieza con quién está de guardia ahora y cuándo no hay nadie: consulta [Mensajes de guardia](/docs/workspace-connections/slack#mensajes-de-guardia). Con **Mencionar a la persona que entra de guardia** activado, la línea la menciona y Microsoft Teams le avisa, una vez que haya conectado su cuenta de Microsoft Teams.

## Probar una regla

**Probar regla** en la fila de una regla publica un mensaje de prueba de esa regla en los canales que nombra, para que lo veas llegar. **Notificación de prueba enviada** dice dónde mirar cuando la prueba salió, y **La prueba falló** dice por qué cuando no. Si la regla crea un canal para cada evento, la prueba también crea uno real, en el equipo de la regla, con el prefijo de la regla y cinco letras al azar, como `prod-abcde`, que todos en el equipo pueden ver: el diálogo lo dice antes de que se ejecute la prueba. El canal se queda después de la prueba; elimínalo en Microsoft Teams cuando termines.

Como **Enviar prueba** junto a un canal en **Ajustes del proyecto** > **Espacio de trabajo** > **Microsoft Teams**, necesita permiso para crear reglas de notificación: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de ajustes**, **Miembro de ajustes**, o **Create Workspace Notification Rule** y **Read Workspace Notification Rule** en un rol personalizado. Para alguien que solo puede ver las reglas, como un **Visor**, **Probar regla** está bloqueado, y su descripción emergente dice lo que hace falta; la API rechaza su prueba con "You do not have permission to send test notifications in this project." En OneUptime Cloud, probar una regla requiere el plan **Growth**, igual que añadir una.

En OneUptime Cloud, **Enviar prueba** junto a un canal o un chat también requiere el plan **Growth**, porque publicar en un canal es lo que hacen las reglas y los resúmenes. **Enviar prueba ahora** en un resumen necesita permiso para crear resúmenes (**Create Workspace Notification Summary** y **Read Workspace Notification Summary** en un rol personalizado) y, en OneUptime Cloud, el plan **Growth**; para cualquier otra persona está bloqueado, y su descripción emergente dice lo que hace falta. Un cliente MCP conectado con acceso de solo lectura no puede enviar ninguna prueba.

## Resúmenes

La pestaña **Resumen** de **Incidentes** > **Espacio de trabajo** > **Microsoft Teams** (y de **Alertas**) publica un resumen periódico en los canales que nombres: cuántos incidentes o alertas hubo, qué tan rápido se reconocieron y resolvieron, y una lista con enlaces. Un incidente, una alerta o un episodio privado cuenta como cualquier otro, pero la lista solo muestra su número con el enlace, como en `INC-7 (private incident)`: no todos en el canal pueden abrirlo. Un resumen nuevo sale cada semana y cubre los últimos 7 días. Deja **Enviar el primer informe a las** vacío y el primero sale a las 09:00 al comienzo de la semana, el día o el mes siguiente; el formulario dice cuándo.

Un resumen sale según el reloj de su **Zona horaria**, que empieza en la tuya. Mantiene allí su hora del día todo el año: uno configurado para las 09:00 en Berlín sigue saliendo a las 09:00 en Berlín después del cambio de horario de verano, y las fechas de su mensaje también son las de Berlín. Mediante la API, envía `timezone` como nombre de zona horaria IANA, como `Europe/Berlin`. Un resumen creado sin zona horaria toma la del perfil de quien lo creó, o UTC cuando lo crea una clave de API.

El formulario de un resumen tiene cuatro pasos: **Información básica** (su nombre, los canales y su **Equipo**), **Programación**, **Contenido** (**Qué incluir**) y **Filtros** (qué incidentes o alertas cuenta).

**Equipo** lista los equipos de tu conexión de Microsoft Teams, y aparece cuando hay más de uno; con un solo equipo, el resumen se publica en él. Un resumen guardado con un nombre de equipo escrito lo conserva, mostrado tal como se escribió, hasta que eliges un equipo. Cuando no se pueden listar los equipos, el formulario pide el **Nombre del equipo** como texto, comparado con el nombre del equipo sin distinguir mayúsculas; un nombre que comparten dos equipos se rechaza.

**Enviar prueba ahora** en la fila de un resumen lo publica al momento. **Resumen enviado** dice que todos los canales lo recibieron; **La prueba falló** dice cuántos canales no, y lista cada uno bajo su motivo, como un canal que no se encontró. Los canales que recibieron la prueba la conservan. El resultado de cada canal, de una prueba o de un envío programado, es una fila en la pestaña **Espacio de trabajo** de **Ajustes del proyecto** > **Notificaciones** > **Registros de notificación**: **Éxito**, o **Error** con el porqué en **Motivo**. **Último envío** solo avanza cuando al menos un canal recibió el resumen.

## Reglas de notificación por debajo del plan Growth

En OneUptime Cloud, las reglas de notificación y los resúmenes están en el plan **Growth** y superiores. Un proyecto por debajo conserva las reglas y los resúmenes que ya tiene, y siguen publicando en Microsoft Teams. Por eso la página **Microsoft Teams** de cada producto (Incidentes, Alertas, Mantenimiento programado, Guardia, Monitores) muestra la nota del plan con ellos debajo (**Reglas de notificación aún configuradas**, **Resúmenes aún configurados**): elimina una regla, o desactiva o elimina un resumen. Añadir o cambiar reglas y resúmenes requiere **Growth**.

## Recibir avisos en Microsoft Teams

Para recibir avisos por mensaje directo cuando estás de guardia, añade Microsoft Teams como uno de tus métodos de notificación:

:::steps
1. Conecta tu propia cuenta de Microsoft Teams (consulta [Conectar Microsoft Teams](#conectar-microsoft-teams)).
2. Ve a **Ajustes de usuario** > **Métodos de notificación**, abre la pestaña **Aplicaciones del espacio de trabajo** y haz clic en **Añadir cuenta de Microsoft Teams**.
3. Haz clic en **Enviar mensaje de prueba** en su fila. El mensaje llega a tus chats de Microsoft Teams.
:::

Al añadirlo, entra de inmediato en tus reglas de guardia, así que a partir de entonces los avisos te llegan en Microsoft Teams. Cambia qué avisos recibe en **Ajustes de usuario** > **Cómo contactarme**.

## Guardar mensajes como notas

Reacciona a un mensaje, o a una respuesta, en el canal que OneUptime creó para un incidente, una alerta, un episodio o un evento de mantenimiento, y OneUptime lo guarda como nota en ese registro. Detecta la reacción en menos de un minuto y lo confirma con una respuesta en el hilo:

| Reacción | Se guarda como |
| --- | --- |
| 📌 o 📍 | Una nota privada, que solo puede leer quien puede ver el registro |
| 📣 o 📢 | Una nota pública, mostrada en la página de estado. Solo incidentes y eventos de mantenimiento. En un incidente privado, una nota privada, y la confirmación dice por qué. Cuando las notas públicas del proyecto necesitan aprobación, se muestra una vez aprobada, y la confirmación dice a quién espera: consulta [Aprobación de notas públicas](/docs/incidents/notes-owners-and-feed#aprobación-de-notas-públicas). |

La nota conserva el mensaje tal como lo mostraba Microsoft Teams: su formato, sus enlaces y su código, las personas que menciona por su nombre, y sus archivos e imágenes como enlaces a ellos. Una nota pública deja fuera los archivos y las imágenes, ya que solo se abren para tu equipo.

Son las palabras de quien escribió el mensaje: su nombre de OneUptime si su cuenta de Microsoft Teams está conectada y, si no, el nombre que muestra Teams. Una nota privada se coloca en la cronología en el momento en que se publicó el mensaje, por mucho después que se guarde. Una nota pública se coloca cuando se guarda, que es cuando la muestra la página de estado. La cronología dice quién la guardó. La nota no se vuelve a publicar en el canal, donde el mensaje ya está.

La nota se guarda como tú, con tus permisos, y la app de OneUptime debe estar en el equipo. Si tu cuenta de Microsoft Teams aún no está conectada, OneUptime te pide que la conectes, en una respuesta que te menciona, con un botón que guarda el mensaje en cuanto lo hagas.

## Hablar con el bot de OneUptime

Escribe al bot en un chat personal, o menciona a OneUptime con @ en un canal o un chat de grupo: allí solo responde cuando se le menciona.

| Mensaje | Lo que hace el bot |
| --- | --- |
| `help` | Lista lo que puede hacer. |
| `incident [title or number]` | Abre el formulario de incidente, con el título rellenado. El número de un incidente, como `42` o `INC-42`, muestra en cambio ese incidente: consulta [Gestionar un incidente desde Microsoft Teams](#gestionar-un-incidente-desde-microsoft-teams). |
| `maintenance [title]` | Abre el formulario de mantenimiento programado, con el título rellenado. |
| `oncall` | Lista quién está de guardia ahora mismo en cada programación de guardia que puedes ver, hasta cuándo y quién va después. |
| `page [who] [message]` | Avisa a las personas que mencionas con @ sobre tu mensaje, o envía una tarjeta para elegir a quién avisar. Consulta [Avisar a alguien desde Microsoft Teams](#avisar-a-alguien-desde-microsoft-teams). |
| `ask [question]`, o cualquier pregunta en lenguaje natural | OneUptime AI responde sobre tus registros, trazas, métricas, incidentes y monitores, por ejemplo "¿Qué monitores están caídos ahora mismo?". Las respuestas solo leen: si le pides un cambio, dice cómo hacerlo aquí, por ejemplo con `incident` o con los botones de las tarjetas de OneUptime, o enlaza a Preguntar a la IA para todo lo demás. En el canal propio de un incidente o de una alerta, responde sobre ese incidente o esa alerta. También puede leer con los [servidores MCP externos](/docs/ai/external-mcp-servers#en-slack-y-microsoft-teams) de tu proyecto, solo con sus herramientas que leen. |
| `show active incidents`, `show active alerts` | Lista lo que está abierto ahora. |
| `show scheduled maintenance`, `show ongoing maintenance` | Lista los eventos de mantenimiento próximos, o en curso. |

Salvo las listas `show`, son las palabras que van después de `/oneuptime` en Slack; `create incident` y `create maintenance` siguen funcionando. Preguntar a OneUptime AI requiere tu propia cuenta de Microsoft Teams conectada y la IA activada para el proyecto. Si la tuya no está conectada, el bot te pide una vez en cada hilo o chat que la conectes, con un botón **Connect Microsoft Teams account**. Consulta [Preguntar a la IA](/docs/ai/ask-ai).

## Tu inicio en Microsoft Teams

Escribe `home` al bot de OneUptime y te responde con tu inicio: una tarjeta con lo que pasa en el proyecto, tal como puedes verlo.

- **Tu guardia.** Las programaciones de guardia en las que estás de guardia ahora, y hasta cuándo, o si no tu próximo turno.
- **Lo que está abierto.** Los incidentes y alertas abiertos más recientes que puedes leer, cada uno con un enlace a su página en OneUptime.
- **Sus botones.** **Declare incident** y **Page someone** responden como `incident` y `page`, **Who's on call** como `oncall`, y **Refresh** vuelve a leer la tarjeta, en su sitio.

Cuando añades la aplicación OneUptime para ti, el bot te envía tu inicio enseguida. El inicio y las listas `show` leen como tú, así que necesitan tu propia cuenta de Microsoft Teams conectada: mientras no lo esté, el bot responde con un botón **Connect Microsoft Teams account**. **Abrir OneUptime en Microsoft Teams**, en **Ajustes de usuario** > **Espacio de trabajo** > **Microsoft Teams**, abre la aplicación en Teams.

En una organización de Microsoft 365 conectada a más de un proyecto, el inicio muestra un proyecto cada vez. Si tu cuenta de Microsoft Teams está conectada en dos o más de ellos, `home` y la bienvenida muestran uno sin preguntar cuál: el proyecto al que cambiaste por última vez, mientras sigas siendo miembro allí, o si no, el de tus proyectos que se conectó primero a Microsoft Teams. Debajo de su nombre, elige otro de los tuyos en la lista **Switch project** y pulsa **Switch**, o, si solo tienes otro, pulsa el botón que lo nombra: la tarjeta se vuelve a dibujar para ese proyecto, y a partir de entonces tu inicio se abre en él.

Cuando la aplicación se añade a un equipo, el bot saluda allí: cómo hacerle una pregunta y dónde añadir una regla de notificación que publique en los canales del equipo.

## Crear incidentes y mantenimientos desde Microsoft Teams

Escribir `incident` o `maintenance` al bot de OneUptime abre un formulario para la persona que lo escribió, en un chat personal, un canal o un chat de grupo por igual. Se rellena como esa persona: como la cuenta de OneUptime a la que está conectada su cuenta de Microsoft Teams (consulta [Conectar Microsoft Teams](#conectar-microsoft-teams)), con los permisos de esa cuenta en el proyecto. A quien no tiene la cuenta conectada, o cuya cuenta de OneUptime ya no es miembro del proyecto, se le dice qué hacer en una respuesta que lo menciona, en lugar de recibir el formulario.

- **Quién puede usarlos.** Las personas que pueden declarar un incidente o crear un evento de mantenimiento en OneUptime: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de incidentes** e **Miembro de incidentes** para un incidente (**Create Incident** en un rol personalizado), y **Administrador de mantenimiento programado** y **Miembro de mantenimiento programado** para un evento (**Create Scheduled Maintenance**). A cualquier otra persona se le avisa, y no recibe formulario.
- **Qué ofrece un formulario.** Cada lista — gravedades, monitores, estados de monitor, políticas de guardia y etiquetas — contiene lo que puede leer la persona que lo pidió, igual que la misma lista en OneUptime, y las notas "not shown" de la tarjeta solo cuentan esos: con un rol limitado a algunas etiquetas, los monitores y las políticas de guardia que llevan esas etiquetas. Una lista que no puede leer en absoluto se omite. Las políticas de guardia archivadas nunca se ofrecen.
- **De qué trata el incidente.** En la tarjeta de incidente, **Affected Resources** busca entre los hosts, dispositivos de red, clústeres, bases de datos, recursos en la nube y servicios del proyecto mientras alguien escribe, entre los que esa persona puede leer, y vincula al incidente los elegidos: OneUptime AI investiga y corrige aquello a lo que está vinculado un incidente (consulta [Sobre qué incidentes actúan las correcciones de un clúster](/docs/ai/ai-sre#sobre-qué-incidentes-actúan-las-correcciones-de-un-clúster)). La tarjeta omite el campo cuando la persona que la pidió no puede leer ninguno de ellos, o cuando el proyecto no tiene ninguno. Los monitores solo se vinculan cuando alguien los elige en la lista de monitores de la tarjeta, como dice esa lista: un monitor vinculado a un incidente que declara una persona pausa sus comprobaciones hasta que el incidente se resuelve, salvo que esté configurado para mantener el monitoreo durante los incidentes (consulta [Monitoreo mientras un incidente está abierto](/docs/incidents/declaring-incidents#monitoreo-mientras-un-incidente-está-abierto)). La confirmación del bot nombra el incidente por su número, enlaza a él y nombra a qué está vinculado. Un recurso elegido que ya no se puede vincular (eliminado, archivado o que la persona que envía la tarjeta ya no puede ver) se omite, y el bot se lo dice a esa persona en una respuesta que la menciona.
- **En el canal propio de una alerta.** Escrito en el canal que OneUptime creó para una alerta, mientras la alerta está abierta, `incident` abre una tarjeta que dice que el incidente se declara desde esa alerta, y empieza con el título de la alerta y los recursos a los que está vinculada que puede ver la persona que la pidió. El incidente se vincula a la alerta, como uno declarado desde la página de la alerta, los propietarios de la alerta también son sus propietarios, y el incidente de una alerta privada también es privado. Cuando la persona que envía la tarjeta no puede vincular alertas a incidentes, el incidente se declara sin el vínculo, y el bot le dice por qué.
- **Suscriptores de la página de estado.** La tarjeta de incidente pregunta **Notify Status Page Subscribers**, justo después de sus monitores, activado o no según tu proyecto haga empezar la casilla en OneUptime (consulta [Notificaciones a suscriptores](/docs/incidents/settings#notificaciones-a-suscriptores)), y el incidente se declara como se deje el interruptor. No se pregunta para el incidente de una alerta privada, que ninguna página de estado muestra. La confirmación del bot dice si se notificará a los suscriptores de la página de estado, nombrando las páginas de estado (una que la persona que envía la tarjeta no puede leer se cuenta, nunca se nombra), o por qué no: el interruptor estaba desactivado, el incidente es privado o no tiene monitores, ninguna página de estado muestra sus monitores, o esas páginas aún no tienen suscriptores. Cuando el interruptor estaba desactivado, también dice cómo avisarles más tarde.
- **En qué estado empieza el incidente.** Un incidente declarado desde la tarjeta se considera declarado a mano, igual que uno declarado en OneUptime. En un proyecto que hace empezar reconocidos los incidentes declarados a mano, empieza reconocido cuando no se elige ninguna política de guardia, así que no avisa a nadie: la tarjeta lo dice bajo sus políticas de guardia, y la confirmación del bot dice que quedó reconocido al declararse. Elige una política para que se avise a sus personas. Consulta [Incidentes declarados a mano](/docs/incidents/states-and-severities#incidentes-declarados-a-mano).
- **Qué puede nombrar un formulario.** En un canal o un chat de grupo, cualquiera de los presentes puede enviar el formulario, y se envía como quien lo hace, con sus propios permisos. El incidente o el evento se crea con esos permisos y se atribuye a esa persona. Un monitor, una política de guardia, una etiqueta, una gravedad o un estado que no puede leer, o uno de otro proyecto, se rechaza como uno que el proyecto no tiene, y no se crea nada: el bot responde "One of the values you picked ... is not available in this project any more. Please pick it again."

**Execute On-Call Policy** en un incidente, una alerta o un episodio funciona igual: necesita permiso para ejecutar una política de guardia (**Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias**, o **Execute On-Call Policies** en un rol personalizado) y para leer ese incidente, alerta o episodio, y ofrece las políticas de guardia activas que la persona puede leer, para elegir una o varias. Cada política elegida avisa a sus personas hasta que una de ellas responda o el incidente, la alerta o el episodio se resuelva, aunque alguien ya lo haya reconocido, y la tarjeta lo dice bajo su lista. Si una no puede iniciarse, las demás se inician igualmente, y la respuesta la nombra, con el motivo. Ver un monitor o una política de guardia desde una tarjeta también lo lee como la persona que pulsó el botón.

## Avisar a alguien desde Microsoft Teams

En un canal o un chat de grupo, `@OneUptime page @Nawaz Dhandala The checkout API is throwing 500s` avisa a Nawaz de inmediato. Recibe una llamada, un SMS, una notificación push o un correo electrónico, como dice su «Cómo contactarme», y cada uno le dice quién le avisó, mediante qué equipo o programación, y tu mensaje. Dónde envías el comando decide de qué trata el aviso:

- **En el canal propio de un incidente o de una alerta**, el que OneUptime creó para él, el aviso trata de ese incidente o esa alerta, y no se crea nada nuevo. Allí el mensaje es opcional: basta con `@OneUptime page @Nawaz Dhandala`. Las personas a las que avisas reciben avisos hasta que una de ellas responde, desde el aviso o reconociendo el incidente o la alerta; que otra persona lo reconozca no detiene el aviso, y resolverlo sí.
- **En cualquier otro lugar**, como otro canal, un chat de grupo, un chat personal con el bot o el canal de un incidente o una alerta ya resueltos, OneUptime crea una alerta cuyo título es tu mensaje, y avisa hasta que alguien reconoce la alerta. Lo dice la tarjeta, y el aviso que se muestra en la conversación nombra la alerta.
- **A quién se avisa de inmediato.** A las personas que mencionas con @, y a quienes están de guardia en las programaciones que sigue una etiqueta que mencionas con @ (consulta [Etiquetas de guardia](#etiquetas-de-guardia)), cuando un mensaje las sigue, o sin mensaje en el canal propio de un incidente o de una alerta. OneUptime identifica a una persona por la cuenta de OneUptime a la que está conectada su cuenta de Microsoft Teams, o si no, por su dirección de correo electrónico en Microsoft Teams. Nunca se avisa a nadie de fuera del proyecto.
- **Todo lo demás recibe una tarjeta.** Sin nadie mencionado con @, como en un chat personal con el bot, sin mensaje donde el aviso lo necesita, con una etiqueta que no sigue ninguna programación de guardia que puedas ver, o con una persona que OneUptime no puede identificar, el bot responde con la tarjeta **Page someone**, con lo que escribiste ya rellenado, y dice a quién no pudo elegir. En el canal propio de un incidente o de una alerta, la tarjeta se abre con ese incidente o esa alerta. Elige personas, un equipo, una programación de guardia, que avisa a quien esté de guardia en ella ahora, o una política de guardia, que avisa mediante sus reglas de escalado, y envíala. Cualquiera en la conversación puede enviar la tarjeta, en su propio nombre. Una vez que ha avisado, la tarjeta se elimina, para que nadie avise con ella dos veces.
- **Dónde se muestra.** La conversación muestra el aviso como una sola tarjeta, que se mantiene al día: a quién se avisó y cómo, cada equipo por su nombre con sus personas detrás, tu mensaje, y quién lo reconoció. Donde el bot no puede publicarla, su respuesta dice a quién se avisó, con un enlace al incidente o a la alerta.
- **Quién puede avisar.** En el canal propio de un incidente o de una alerta, quien pueda ejecutar una política de guardia (**Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias**, o **Execute On-Call Policies** en un rol personalizado) y leer ese incidente o esa alerta. En cualquier otro lugar el aviso crea una alerta, así que requiere además permiso para crearla: **Propietario del proyecto**, **Administrador del proyecto** y **Miembro del proyecto**, o **Miembro de guardias** junto con **Miembro de alertas** (**Execute On-Call Policies** y **Create Alert** en un rol personalizado). Avisar directamente a personas, a un equipo o a una programación, sin una política de guardia detrás del aviso, requiere además acceso a todas las políticas de guardia del proyecto. A cualquier otra persona se le indica en una respuesta, y no se avisa a nadie. En OneUptime Cloud, avisar requiere el plan Growth: por debajo de él, OneUptime indica el plan que necesita, y no se avisa a nadie.

Para mantener informadas a unas personas mientras otras responden, avísalas como observadores. En el canal propio de un incidente o de una alerta, escribe `as observers` después de a quién avisar, como en `@OneUptime page @Oversight as observers Team Y is on it`, o elige **Observers: keep them informed** en **Page them as** en la tarjeta. Su aviso dice que son observadores, y reconocerlo solo dice que lo han visto: el incidente o la alerta no se reconoce, no se detiene el aviso de nadie más, y donde se muestra el aviso, dice que se les avisa como observadores. Un aviso sobre algo nuevo necesita que alguien responda, así que en cualquier otro lugar `as observers` se rechaza y no se avisa a nadie.

## Etiquetas de guardia

Mantén una etiqueta de Microsoft Teams, como `@Payments on-call`, igual a quienes están de guardia en una o varias programaciones de guardia, para que cualquiera de su equipo pueda mencionarla con @ y llegar a ellos. OneUptime cambia los miembros de la etiqueta en cada relevo y cada sustitución, y la comprueba cada 15 minutos.

:::steps
### Conectar una etiqueta a una programación

Abre la programación en **Guardia** > **Programaciones de guardia**. En su tarjeta **Etiquetas de Microsoft Teams**, haz clic en **Conectar etiqueta**, elige el equipo y escribe el nombre de la etiqueta: la etiqueta del equipo con ese nombre, o una nueva que crea OneUptime. Sus miembros se sustituyen al instante por quienes están de guardia.

### Conectarla también a la programación secundaria

Para una etiqueta que tenga a la guardia principal y a la secundaria, conecta la misma etiqueta en la página de la programación secundaria. Una etiqueta puede seguir cualquier número de programaciones.
:::

- **Qué muestra la tarjeta.** Quién está ahora en cada etiqueta, su equipo, las otras programaciones que sigue y si está **Al día**. Una etiqueta solo incluye a miembros de su equipo: quien está de guardia pero no está en el equipo aparece con el motivo.
- **Nadie de guardia.** OneUptime saca a todos de la etiqueta hasta que alguien esté de guardia. Una etiqueta nueva necesita a alguien del equipo de guardia, porque Microsoft Teams no crea etiquetas vacías.
- **Avisar a la etiqueta.** `@OneUptime page @Payments on-call The checkout API is down` avisa a quienes están de guardia en las programaciones que sigue la etiqueta. Consulta [Avisar a alguien desde Microsoft Teams](#avisar-a-alguien-desde-microsoft-teams).
- **Qué necesita Microsoft 365.** Cambiar etiquetas requiere el permiso `TeamworkTag.ReadWrite.All` de la aplicación, que un administrador de Microsoft 365 concede con **Conceder consentimiento de administrador** en **Ajustes del proyecto** > **Espacio de trabajo** > **Microsoft Teams**. Si tu organización dio su consentimiento antes de que OneUptime pudiera mantener etiquetas, vuelve a darlo una vez.
- **Quién puede conectar una.** Los roles que pueden editar programaciones: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias**, o **Edit On-Call Schedule** en un rol personalizado. En OneUptime Cloud, conectar una requiere el plan **Growth**.
- **Desconectar.** OneUptime deja de cambiar la etiqueta. La etiqueta y sus miembros se quedan en Microsoft Teams tal como están.

## Gestionar un incidente desde Microsoft Teams

La tarjeta de un incidente tiene cuatro botones, **Acknowledge Incident**, **Resolve Incident**, **Add Note** y **View Incident**, y el resto en su menú, el botón de tres puntos:

| Elemento del menú | Qué hace |
| --- | --- |
| **Change Severity** | Establece la gravedad del incidente. |
| **Change Incident State** | Pasa el incidente a un estado posterior. |
| **Assign Role** | Da a alguien un rol en el incidente, como **Incident Commander**. Un rol para una sola persona pasa a esa persona. |
| **Page Someone** | Avisa a personas, a un equipo, a quien esté de guardia en una programación o a una política de guardia sobre el incidente, con un mensaje opcional. Todas las personas a las que avisa, también las de una política, reciben avisos hasta que una de ellas responde o el incidente se resuelve. |
| **Edit Custom Fields** | Establece los campos personalizados del incidente, cada uno rellenado con lo que tiene el incidente. Un campo que se deja vacío se borra. |

`incident 42`, escrito al bot, responde con el incidente 42, estos botones y su menú. Escribe el número como lo muestra OneUptime: `42`, `#42` o `INC-42`. En el canal propio de un incidente, `incident` sin nada más muestra ese incidente.

- **Quién puede usarlos.** Las personas que pueden hacer el mismo cambio en OneUptime, como en Slack: consulta [Gestionar un incidente desde Slack](/docs/workspace-connections/slack#gestionar-un-incidente-desde-slack). Cada elemento responde con una tarjeta, rellenada como la persona que lo pulsó puede ver el incidente. Cualquiera en la conversación puede enviar la tarjeta, como sí mismo, con sus propios permisos.
- **Qué pasa.** El cambio se hace como la persona que envió la tarjeta, como en OneUptime, y el feed del incidente dice qué cambió. El bot lo dice en una respuesta que la menciona, y quita la tarjeta, para que nadie la envíe dos veces. **Page Someone** dice a quién se avisó, o por qué no se avisó a nadie; un incidente que ya está resuelto no avisa a nadie.
- **En qué se diferencia Microsoft Teams.** Una tarjeta no puede decir qué está mal debajo de un campo: un valor que no encaja se indica en una respuesta, y la tarjeta se queda para corregirla y enviarla de nuevo. Un campo de fecha y hora es un día y una hora, en tu propia zona horaria. Un cliente de Teams antiguo muestra el menú como más botones. `incident 42` responde en la conversación, donde todos los que están en ella pueden ver el incidente.
- **Tarjetas publicadas antes del menú.** Conservan su botón **Execute On-Call Policy**, y sigue funcionando: **Page Someone** también avisa a una política de guardia. Las alertas y los episodios conservan el suyo.

## Actuar sobre incidentes, alertas y eventos desde Microsoft Teams

Los botones de las tarjetas de OneUptime actúan como la persona que los pulsa, en un chat personal, un canal o un chat de grupo por igual: como la cuenta de OneUptime a la que está conectada su cuenta de Microsoft Teams, con los permisos de esa cuenta en el proyecto. **Acknowledge**, **Resolve**, **Change State**, **Add Note** y **Execute On-Call Policy** en un incidente, una alerta o un episodio, y **Mark as Ongoing**, **Mark as Complete**, **Change State** y **Add Note** en un evento de mantenimiento, hacen cada uno el cambio que hace la misma acción en OneUptime, y se atribuye allí a esa persona: la línea de tiempo de estados y el feed del registro muestran quién cambió su estado, y la nota es suya. Una nota guardada desde un mensaje con una reacción se publica del mismo modo.

- **Quién puede usarlos.** Las personas que pueden hacer el mismo cambio en OneUptime. Reconocer, resolver o cambiar el estado de un incidente necesita permiso para cambiar su estado: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de incidentes** e **Miembro de incidentes**, o **Create Incident State Timeline** en un rol personalizado. Una alerta, un episodio o un evento de mantenimiento necesita el mismo permiso para su propio tipo (**Create Alert State Timeline**, por ejemplo), y una nota necesita permiso para publicar ese tipo de nota. Como el panel de estado de OneUptime, no piden permiso para editar el incidente o la alerta en sí. A cualquier otra persona se le avisa, y nada cambia.
- **Qué registros.** Los que la persona puede leer, como en OneUptime: con un rol limitado a algunas etiquetas, los incidentes, alertas, episodios y eventos que las llevan. Un botón en cualquier otro registro dice por qué, y nada cambia: en un incidente al que no llega su rol, "your access in this project does not include this incident. Ask a Project Admin for access to it."; en un incidente privado del que no es responsable, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; y en uno eliminado desde entonces, "the incident was not found. It may have been deleted." En OneUptime Cloud, un cambio que el plan del proyecto no incluye se rechaza indicando el plan que necesita.
- **Qué ofrece Change State.** Los estados que la persona puede leer y a los que el registro puede pasar a continuación, en el orden del proyecto: ninguno anterior al estado en que está, tanto para un episodio como para un incidente, una alerta o un evento de mantenimiento, ya que un cambio de estado nunca hace subir un registro en su lista (consulta [El orden es una restricción real](/docs/incidents/states-and-severities#el-orden-es-una-restricción-real-no-una-preferencia-de-visualización)). Un estado que es [solo para algunas etiquetas](/docs/incidents/states-and-severities#limitar-un-estado-a-algunos-incidentes) se omite cuando el registro no tiene ninguna de ellas. Si no puede leer ninguno, el bot dice "No incident states are available to you in this project. Ask a Project Admin for access to them."; si el registro está en el último estado que puede alcanzar, dice "There is no later state to move this incident to." Ninguno de los dos muestra una tarjeta vacía.
- **Add Note en un incidente privado.** Un incidente privado no admite notas públicas, así que su tarjeta no pide tipo de nota y añade una nota privada. Una tarjeta enviada antes de que se hiciera privado también añade una nota privada, y lo dice. Consulta [Los incidentes privados solo admiten notas privadas](/docs/incidents/notes-owners-and-feed#los-incidentes-privados-solo-admiten-notas-privadas).
- **Dónde recibe la respuesta.** En una respuesta en la misma conversación, el hilo de la tarjeta en un canal, que menciona a la persona, para que Microsoft Teams le avise. Un botón pulsado demasiado tarde dice quién llegó primero, y cuándo, por ejemplo "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Si su cuenta no está conectada.** La respuesta le pide conectarla, con un botón **Connect Microsoft Teams account**. El botón abre sus propios ajustes de Microsoft Teams en OneUptime y conecta su cuenta en un solo paso, después de iniciar sesión en OneUptime si hace falta. Después, OneUptime termina lo que pulsó, como esa persona, y responde en la misma conversación; para un botón que abre un formulario, o un comando, le pide que lo pulse o lo escriba de nuevo. El botón funciona una vez, durante 30 minutos, y solo para la cuenta de Microsoft que lo pulsó.

## Aprobar una corrección que propone OneUptime AI

Una corrección que OneUptime AI propone para su aprobación se publica en los canales del incidente o la alerta como una tarjeta con sus cambios y tres botones. **Review and approve** responde con una tarjeta con todo lo que ejecuta la corrección y **Approve and run**, que ejecuta exactamente eso, como la persona que lo pulsa; una vez aprobada, esa tarjeta se retira y se le dice que la corrección se está aplicando. **Dismiss** descarta la corrección, y **View in OneUptime** abre el incidente o la alerta. Actúan como la persona que los pulsa, como cada botón de las tarjetas de OneUptime: aprobar requiere permiso para aprobar correcciones en el proyecto y, para una corrección en un clúster o recurso, para editarlo. Una corrección que cambió después de publicarse su tarjeta se rechaza, y no se ejecuta nada. Consulta [Aprobar o descartar una corrección desde Slack o Microsoft Teams](/docs/ai/ai-sre#aprobar-o-descartar-una-corrección-desde-slack-o-microsoft-teams).

## Aprobar una nota pública

Cuando las notas públicas de tu proyecto necesitan aprobación y activas Microsoft Teams para **Aprobación de notas públicas** en tus ajustes de notificaciones, cada nota pública que espera un paso que tú apruebas llega a tu chat personal con el bot de OneUptime como una tarjeta: quién la envió, el paso que espera, la nota y tres botones. **Approve** la aprueba para ese paso; en el último paso se llama **Approve and publish** y la nota se publica al instante. **Reject** responde con una tarjeta que pregunta **Why are you rejecting it?**: el motivo es obligatorio y el autor de la nota lo ve; cuando la nota se rechaza, esa tarjeta se elimina. **View in OneUptime** abre la nota. Los botones actúan como tú, con las mismas reglas que en OneUptime: debes figurar en el paso, tú o a través de un equipo, y no puedes decidir sobre una nota que enviaste ni aprobar dos pasos de la misma nota. El bot responde en el mismo chat. Una pulsación después de que otra persona decidiera, o después de que la nota o sus pasos cambiaran, no decide nada y dice qué pasó. Una vez decidida la nota, la tarjeta de cada aprobador sobre ella, incluida la tuya, cambia para decir qué pasó: aprobada para su paso y a quién espera ahora, publicada, rechazada, cambiada o enviada de nuevo para su aprobación, publicada sin aprobación o eliminada. Conserva **View in OneUptime**, y **Approve** y **Reject** desaparecen. Si tu cuenta de Microsoft Teams no está conectada, la respuesta te pide conectarla, y OneUptime aprueba la nota por ti en cuanto lo hagas; para **Reject**, vuelve a pulsarlo. Cuando los pasos de aprobación cambian mientras una nota espera, tu mensaje sobre ella también cambia si la nota ya no espera a tu paso o ya no se te pregunta, y las personas a las que espera ahora reciben su propio mensaje. Consulta [Aprobación de notas públicas](/docs/incidents/notes-owners-and-feed#aprobación-de-notas-públicas).

## Desconectar

- **Desconectar** desvincula solo tu propia cuenta de Microsoft Teams, y elimina con ella tu método de notificación de Microsoft Teams.
- **Desinstalar OneUptime de Microsoft Teams**, en **Ajustes del proyecto** > **Espacio de trabajo** > **Microsoft Teams**, desconecta el proyecto. OneUptime deja de publicar en Microsoft Teams, y los menús **Espacio de trabajo** dejan de listarlo. Las reglas de notificación y los resúmenes se conservan para cuando vuelvas a conectar.

> [!WARNING]
> Desinstalar también desvincula la cuenta de Microsoft Teams de cada miembro del proyecto, y elimina los métodos de notificación de Microsoft Teams y los pasos de «Cómo contactarme» que los usaban. Un proyecto está conectado a una sola organización de Microsoft 365: para pasarlo a otra, elige en su lugar **Connect a Different Organization** en el mismo menú. Desinstala OneUptime de la misma manera y luego pide el consentimiento a un administrador de Microsoft 365 de la otra organización.

## Solución de problemas

:::details Una prueba dice que la app de OneUptime no está instalada en el equipo
Microsoft rechazó la publicación porque el bot no está en ese equipo. Añade la app al equipo (consulta [Conectar Microsoft Teams](#conectar-microsoft-teams)) o, para un canal privado, al propio canal. Añadirla a un equipo no hace nada por los demás.
:::

:::details La tarjeta de Microsoft Teams o una regla dice «No funciona»
La tarjeta de Microsoft Teams del proyecto dice **No funciona**, desde cuándo y qué respondió Microsoft Teams, cuando rechaza todas las publicaciones que OneUptime hace para el proyecto: un administrador de Teams bloqueó la app (`403 BotDisabledByAdmin`), o la conexión perdió su acceso (`403`, o un `401` de Microsoft Graph). OneUptime se entera con la primera publicación que Microsoft rechaza. Los Propietarios del proyecto y los Administradores del proyecto reciben un correo una vez cada vez que ocurre, y **Salud de la configuración** lo enumera. Desbloquea la app en el centro de administración de Teams si se bloqueó y, después, pulsa **Volver a conectar** en la tarjeta, que vuelve a pedir el consentimiento de un administrador de Microsoft 365: las reglas de notificación se conservan. Cuando Bot Framework rechaza el propio bot del servidor (`401`, `BotNotRegistered`), fallan las publicaciones de todos los proyectos y volver a conectar no ayuda: la tarjeta se queda como está, y Estado de OneUptime en el Admin Dashboard dice qué deben arreglar los administradores del servidor.

Una regla cuyo equipo o canal rechaza sus publicaciones, porque la app no está en el equipo o porque se eliminó el canal, dice **No funciona** en su tarjeta y en **Reglas de notificación**, con lo que respondió Microsoft. Añade la app al equipo, o elige otro canal en la regla. La siguiente publicación que sale allí lo resuelve, y también editar la regla. Que Microsoft esté ocupado (`429`, `503`) no marca nada.
:::

:::details Microsoft Teams no se conectó
Cuando Microsoft te devuelve sin conexión, la página desde la que empezaste dice **Microsoft Teams no se conectó**, y una frase dice por qué: te falta el permiso, el enlace ya se usó o caducó, iniciaste sesión en otra organización de Microsoft 365, o tu organización todavía no tiene equipos. Consulta [La conexión no terminó](/docs/self-hosted/microsoft-teams-integration#la-conexión-no-terminó) para cada frase y qué hacer.
:::

:::details El bot dice que mi cuenta no está conectada
Pulsa **Connect Microsoft Teams account** en la respuesta del bot para conectarla en un solo paso, o vincúlala en **Ajustes de usuario** > **Espacio de trabajo** > **Microsoft Teams** con **Connect my account with Microsoft Teams**. En ambos casos inicias sesión en la organización a la que está conectado el proyecto, como invitado si lo eres allí. Si eres invitado y antes conectaste la cuenta de tu propia organización, vuelve a conectarla.
:::

:::details Microsoft dice que la cuenta seleccionada no existe en el inquilino
Cada inicio de sesión de Microsoft de un proyecto va a la organización de Microsoft 365 a la que está conectado, que nombra la tarjeta **Consentimiento del administrador completado**. Microsoft detiene en su propia página una cuenta que no está en esa organización (`AADSTS50020`) y no te devuelve. Inicia sesión con tu cuenta de esa organización. Para conectar el proyecto a tu organización, elige **Connect a Different Organization** en el menú de esa tarjeta y pide a un administrador de Microsoft 365 de tu organización que conceda el consentimiento.
:::

:::details Todas las notificaciones fallan en un servidor autoalojado
La app de Teams instalada en tus equipos debe ser el paquete que creó tu servidor, y Microsoft debe poder llegar al punto de conexión del bot de tu servidor. Consulta la solución de problemas de la [Integración con Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#solución-de-problemas).
:::

## Próximos pasos

:::cards
- [Slack](/docs/workspace-connections/slack): Las mismas notificaciones y acciones en Slack.
- [Videollamadas](/docs/workspace-connections/video-calls): Da a cada incidente una llamada, publicada con sus novedades.
- [Integración con Microsoft Teams](/docs/self-hosted/microsoft-teams-integration): Configurar el bot de Teams en un servidor autoalojado.
- [Declarar un incidente](/docs/incidents/declaring-incidents): Todas las formas en que empieza un incidente, y lo que se ejecuta entonces.
:::
