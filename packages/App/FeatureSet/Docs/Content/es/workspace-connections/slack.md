# Slack

Conecta OneUptime con Slack para publicar en tus canales los incidentes, alertas, episodios, mantenimientos programados, monitores y novedades de guardia, dar a cada incidente un canal propio y dejar que los respondedores actúen sin salir de Slack: reconocer, resolver, añadir notas, avisar a la guardia y declarar incidentes.

:::cards
- [Conectar Slack](#conectar-slack): Instala OneUptime en tu espacio de trabajo y luego vincula tu propia cuenta.
- [Pedir a todos que conecten su cuenta](#pedir-a-todos-que-conecten-su-cuenta): Escribe de una sola vez a todos los miembros que aún no han conectado su cuenta.
- [Reglas de notificación](#reglas-de-notificación): Decide qué eventos se publican dónde, y cuáles tienen un canal propio.
- [Quién está en el canal de un registro](#quién-está-en-el-canal-de-un-registro): Mira quién está en él, únete y añade personas, desde la página del registro.
- [El comando /oneuptime](#el-comando-oneuptime): Declara incidentes, programa mantenimientos, mira quién está de guardia y pregunta a la IA.
- [Grupos de usuarios de guardia](#grupos-de-usuarios-de-guardia): Mantén un grupo de usuarios igual a quienes están de guardia, y avísalo.
- [Actuar sobre incidentes, alertas y eventos desde Slack](#actuar-sobre-incidentes-alertas-y-eventos-desde-slack): Los botones de los mensajes de OneUptime.
:::

## Cómo funciona

```mermaid title="De un evento en OneUptime a un mensaje en Slack"
flowchart TB
    event["Un incidente, una alerta o un evento<br/>se crea o cambia"] --> rules{"Reglas de notificación<br/>cuyas condiciones coinciden"}
    rules -->|"Un canal<br/>para cada uno"| own["Un canal propio,<br/>con su gente invitada a medida que se suma"]
    rules -->|"Publicar en canales existentes"| existing["Tus canales existentes"]
    own --> message["Un mensaje con botones"]
    existing --> message
    message -->|"Un respondedor pulsa uno"| change["El cambio se hace en OneUptime,<br/>como esa persona"]
```

Dos conexiones lo hacen posible:

- **La conexión del proyecto**, hecha una vez: la app de OneUptime instalada en tu espacio de trabajo de Slack. Publica los mensajes, crea los canales e invita a las personas.
- **La conexión propia de cada persona**: su cuenta de Slack vinculada a su cuenta de OneUptime. Los botones, los comandos y las reacciones con emoji actúan como esa persona, con sus permisos en el proyecto.

Un espacio de trabajo de Slack puede estar conectado a más de un proyecto, como producción y staging. Un botón o un formulario actúa en el proyecto del registro al que se refiere. Un comando o un mensaje a OneUptime actúa en el proyecto del canal en el que está, como el canal de un incidente, o si no, en el único proyecto en el que está conectada tu cuenta de Slack. Cuando nada lo indica, OneUptime te pregunta a qué proyecto te refieres, con un botón para cada proyecto en el que estás, y continúa allí en cuanto eliges. En una conversación con OneUptime AI, tu elección se mantiene durante el resto del hilo.

## Antes de empezar

- **Un rol que pueda conectar el proyecto:** **Propietario del proyecto**, **Administrador del proyecto** o **Miembro del proyecto**. Desinstalar la app requiere **Propietario del proyecto** o **Administrador del proyecto**.
- **Un espacio de trabajo de Slack** donde puedas instalar apps.
- **El plan Growth en OneUptime Cloud** para las reglas de notificación y los resúmenes. Consulta [Reglas de notificación por debajo del plan Growth](#reglas-de-notificación-por-debajo-del-plan-growth).
- **En un servidor autoalojado,** antes una app de Slack configurada para él. Consulta [Integración con Slack](/docs/self-hosted/slack-integration).

## Conectar Slack

:::steps
### Instalar OneUptime en tu espacio de trabajo de Slack

Ve a **Ajustes del proyecto** > **Espacio de trabajo** > **Slack** y haz clic en **Conectar con Slack**. Elige el espacio de trabajo y autoriza a OneUptime. Slack te devuelve a la misma página, que ahora nombra el espacio de trabajo al que está conectado el proyecto. Mientras no haya ningún espacio de trabajo conectado, la sección **Espacio de trabajo** de los menús Incidentes, Alertas, Mantenimiento programado, Monitores y Guardia contiene **Conectar un espacio de trabajo**, que también lleva aquí.

### Conectar tu propia cuenta de Slack

Instalar la app vincula la cuenta de quien la instaló. Todos los demás vinculan su propia cuenta de Slack en **Ajustes de usuario** > **Espacio de trabajo** > **Slack** con **Connect my account with Slack**, para actuar sobre los incidentes y recibir mensajes directos como ellos mismos. Esa sección aparece en cuanto el proyecto está conectado a Slack. Para incluir a todo un equipo de una vez, consulta [Pedir a todos que conecten su cuenta](#pedir-a-todos-que-conecten-su-cuenta).

### Añadir una regla de notificación

Ve a **Incidentes** > **Espacio de trabajo** > **Slack**. La sección **Espacio de trabajo** solo lista los espacios de chat que tu proyecto ha conectado, así que **Slack** aparece ahí en cuanto está conectado. Crea una regla, por ejemplo una que cree un canal de Slack para cada incidente nuevo con todos los que trabajan en él: las personas avisadas, el comandante de incidente y los propietarios. Consulta [Reglas de notificación](#reglas-de-notificación).

### Probar la regla

Haz clic en **Probar regla** en la fila de la regla. Llega un mensaje de prueba a los canales que nombra la regla. Consulta [Probar una regla](#probar-una-regla).
:::

## Organizaciones de Slack Enterprise

Con Slack Enterprise Grid, un proyecto puede funcionar en varios espacios de trabajo de tu organización. Instala OneUptime para toda la organización en lugar de para un solo espacio de trabajo:

1. Un administrador o propietario de la organización hace clic en **Conectar con Slack** en **Ajustes del proyecto** > **Espacio de trabajo** > **Slack**, elige la organización en lugar de uno de sus espacios de trabajo en la página de instalación de Slack y autoriza a OneUptime.
2. En la configuración de la organización de Slack, un administrador añade OneUptime a cada espacio de trabajo que deba usarlo.
3. La tarjeta **Espacios de trabajo de Slack** muestra esos espacios de trabajo. Haz clic en **Actualizar** después de añadir OneUptime a otro espacio de trabajo.

- **Qué espacio de trabajo usa una regla.** Las reglas de notificación eligen el **Espacio de trabajo de Slack** de sus canales. Si se deja vacío, la regla usa el espacio de trabajo predeterminado y busca allí primero los canales que nombra. **Establecer como predeterminado** en la tarjeta cambia el predeterminado. Si se quita OneUptime del espacio de trabajo predeterminado, el primero de los espacios de trabajo restantes por orden alfabético pasa a ser el predeterminado. Sigue siéndolo cuando OneUptime se vuelve a añadir al espacio de trabajo anterior.
- **Un espacio de trabajo del que se quitó OneUptime.** Una regla que lo elige no publica en otro espacio de trabajo en su lugar: la tarjeta de la regla, **Probar regla** y los registros de notificación dicen que OneUptime ya no está añadido a él. La tarjeta **Canal de Slack** también lo dice cuando el canal está en ese espacio de trabajo. Vuelve a añadir OneUptime a ese espacio de trabajo en la configuración de la organización de Slack, o elige otro espacio de trabajo en la regla.
- **Dónde funciona OneUptime.** Los botones, los comandos, la pestaña Home y OneUptime AI funcionan en cada uno de esos espacios de trabajo, y los miembros conectan su propia cuenta de Slack desde cualquiera de ellos.
- **Un proyecto conectado a un solo espacio de trabajo.** Si ese espacio de trabajo forma parte de la organización, el proyecto conserva sus reglas, canales y cuentas conectadas cuando se instala para toda la organización con **Instalar para la organización** en la misma página. Ese espacio de trabajo pasa a ser el predeterminado.
- **En un servidor autoalojado,** una aplicación de Slack creada a partir del manifiesto de OneUptime ya lo permite: el manifiesto establece `org_deploy_enabled`.

## Pedir a todos que conecten su cuenta

Nadie puede conectar la cuenta de Slack de otra persona, ni siquiera un administrador: cada uno inicia sesión con la suya. Para incluir a todo un equipo, un **Propietario del proyecto** o **Administrador del proyecto** pide a todos a la vez que conecten su cuenta, en **Ajustes del proyecto** > **Espacio de trabajo** > **Slack**. La tarjeta **Members' Slack accounts** dice cuántos miembros han conectado su cuenta. **Ask everyone to connect** envía a cada miembro que aún no lo ha hecho un mensaje directo de OneUptime en Slack, con un botón **Connect Slack account** que conecta su cuenta con un clic.

- **Quién recibe un mensaje.** Cada miembro del proyecto que no ha conectado su cuenta de Slack, encontrado en Slack por su dirección de correo electrónico. A quien ya se le pidió en las últimas 24 horas no se le vuelve a pedir, así que volver a pedirlo al día siguiente solo se lo recuerda a quienes aún no han conectado su cuenta.
- **Qué dice la tarjeta.** Cuánto han avanzado los mensajes mientras se envían, y después quién lo pidió y cuántos miembros recibieron un mensaje. Los miembros que OneUptime no encontró en Slack por su dirección de correo electrónico aparecen con su nombre en la tarjeta: ellos mismos conectan su cuenta en **Ajustes de usuario** > **Espacio de trabajo** > **Slack**.
- **Qué conecta el botón.** La cuenta de Slack de quien lo pulsa e inicia sesión, a su propia cuenta de OneUptime. Un mensaje reenviado a otra persona no conecta nada a la cuenta del miembro al que iba dirigido.

## Reglas de notificación

Una regla de notificación indica qué eventos se publican en Slack, y dónde. Cada producto tiene sus propias reglas, en **Espacio de trabajo** > **Slack** de su menú:

| Producto | Pestañas de su página **Slack** |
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
| **Destino** | Dónde publica: **Publicar en canales existentes** con los nombres de los canales, **Crear un canal para cada incidente** (o alerta, episodio, evento, monitor o política de guardia) con quién se une a él, o ambos. Bajo el paso, **Qué hace esta regla** lo dice en frases, como la tarjeta de la regla. |
| **Actualizaciones** | Solo incidentes, alertas, episodios, eventos de mantenimiento, políticas de guardia y casos de seguridad: qué actualizaciones publica la regla después del primer mensaje del registro. **Todas las actualizaciones** las publica todas, y una regla nueva empieza con ella, salvo la de una política de guardia. **Solo actualizaciones clave** publica las que más importan, que el paso enumera para cada tipo de registro: para un incidente, su resolución o reapertura, los cambios de gravedad, las notas públicas y el post mortem; para una política de guardia, quién está de guardia ahora y cuándo no hay nadie, con la que empieza una regla nueva de política de guardia; para un caso de seguridad, los casos nuevos y de mayor prioridad, las aprobaciones pendientes, los objetivos de respuesta y los casos que OneUptime AI deriva a personas. **Elegir actualizaciones** te deja marcarlas una a una, entre ellas los cambios de campos personalizados de un incidente o una alerta y los recordatorios de que un registro sigue abierto. Elijas lo que elijas, la regla publica el primer mensaje del registro, y una videollamada cuando empieza. Un caso de seguridad no tiene primer mensaje: su regla publica solo los avisos que elige. Consulta [Mensajes de guardia](#mensajes-de-guardia). |
| **Videollamada** | Solo incidentes y alertas: iniciar una llamada para cada uno. Consulta [Videollamadas](/docs/workspace-connections/video-calls). |

Cada condición se lee como una frase: el campo, cómo se compara y el valor. Los valores para elegir vienen de las listas del propio proyecto, como sus estados, gravedades, etiquetas y monitores. Una regla de guardia elige sus políticas en **Política de guardia**, que sigue coincidiendo con una política aunque se le cambie el nombre, mientras que **Nombre de la política de guardia** busca palabras en el nombre de una política. Cada tipo de evento que tiene propietarios tiene una condición de propietario, como **Propietario del incidente**: elige personas y equipos, y coincide con las personas y los equipos registrados como propietarios del evento. Pertenecer a un equipo propietario del evento no cuenta. Un nuevo incidente, alerta, episodio, evento de mantenimiento, monitor o política de guardia se compara con los propietarios y las etiquetas con los que se crea, los añada quien los añada — su formulario, sus reglas de propietario y de etiquetas, la persona que lo creó, su monitor o la regla de agrupación que lo abrió —, así que su mensaje de creación llega a los canales que nombra una regla así, y lo que se diga de él mientras tanto sigue a ese mensaje. Un propietario añadido más tarde hace que la regla coincida a partir de esa actualización, y una regla que crea canales crea el canal entonces. Un valor archivado, como una gravedad o una política de guardia, no se ofrece para una condición nueva. Una regla que ya tiene uno lo conserva, marcado como **Archivado**, y sigue coincidiendo con los eventos que lo tienen. Un valor que el proyecto ya no tiene, como una gravedad o una política eliminada, o una persona que se fue, se queda en la condición: la tarjeta de la regla y su paso **Condiciones** muestran **Ya no está en este proyecto**, y puedes quitarlo allí. Bajo una condición **Nombre de la política de guardia**, el paso indica con qué políticas coinciden ahora sus palabras, y **Usar «Política de guardia» en su lugar** la convierte en una condición **Política de guardia** con esas políticas, que las sigue encontrando después de cambiarles el nombre.

Una regla de SLO publica los cambios de la política de presupuesto de errores de un SLO: cuando el SLO entra en un nivel, se recupera a uno menos grave o sale de todos los niveles, y cuando sus despliegues se congelan o se vuelven a permitir. Solo publica en canales existentes, ya que un SLO no tiene canal propio. Consulta [Publica en Slack, Microsoft Teams, Mattermost y Matrix](/docs/slo/error-budget-policy#publica-en-slack-microsoft-teams-mattermost-y-matrix).

Un canal que crea la regla lleva el nombre de su registro: el incidente INC-42 recibe `inc-42`, la alerta ALT-7 recibe `alt-7` y, en un proyecto sin prefijos de número, el incidente 42 recibe `incident-42`. El texto de **Prefijo del nombre del canal** va delante, así que `prod-` da `prod-inc-42`, y el formulario muestra el nombre mientras escribes. En un evento de mantenimiento, el prefijo sustituye a su prefijo de número: SM-5 recibe `sm-5`, y `maint-` da `maint-5`. Slack admite letras minúsculas, números, `-` y `_`, hasta 80 caracteres. Si ya existe un canal con ese nombre, como el de otro proyecto o uno archivado, OneUptime añade `-2`, `-3` y así sucesivamente.

Una regla crea su canal la primera vez que un evento la cumple: al crear el evento, o más tarde, cuando una actualización hace que la cumpla mientras sigue abierto. Una regla para incidentes reconocidos crea el canal cuando se reconoce el incidente. Un incidente, una alerta o un episodio privado recibe un canal privado.

**Quién se une al canal** lista a quién añade la regla a su canal, a cada uno a medida que se suma al registro, no solo al crear el canal: **Personas de guardia, a medida que se les avisa**, **Comandante de incidente y otros roles de incidente, a medida que se asignan** (incidentes y episodios de incidente) y **Propietarios, a medida que se añaden**, todos marcados en una regla nueva, y las personas, equipos y programaciones de guardia de **Invitar también** al crear el canal. El comandante de incidente suele asignarse cuando alguien reconoce el incidente por primera vez, y se une a su canal entonces. Una regla guardada antes de que los roles de incidente tuvieran su propia casilla los añade cuando añade a los propietarios o a las personas de guardia, y su casilla aparece marcada. Un canal existente en el que publica una regla no recibe a nadie.

Para una programación de guardia de **Invitar también**, quien esté de guardia en ella cuando se crea el canal se une, tal como lo muestra la página de la programación, y no se le avisa. Para añadir personas solo a los canales de algunos incidentes, da a una segunda regla esas condiciones y esas personas, con el mismo **Prefijo del nombre del canal** que la primera: las reglas que un incidente cumple cuando se crea su canal comparten ese canal, y cada una añade a sus propias personas.

Cada actualización posterior del registro — un cambio de estado, una nota, un nuevo propietario — se publica en sus canales, y en los canales existentes que nombran sus reglas mientras se cumplan sus condiciones, cuando una regla que publica allí la elige en su paso **Actualizaciones**. La excepción son las alertas y los incidentes que mueve su episodio, y las alertas que mueve el incidente al que están vinculadas: su cambio de estado solo se publica en su propio canal, si tienen uno, y el episodio o el incidente dice en un solo mensaje cuántos se movieron. Un canal en el que publican tus reglas y que se entera de ellos, pero no del episodio o del incidente, los recibe una sola vez, en un mensaje que los nombra. Con **Archivar el canal cuando se resuelva el incidente** activado, o su equivalente para alertas, episodios, eventos, monitores y políticas de guardia, la regla que creó un canal lo archiva cuando el registro se resuelve, se completa o se elimina, digan lo que digan entonces sus condiciones. Un incidente, una alerta o un episodio creado ya resuelto no recibe canal propio; su mensaje de creación igualmente va a los canales que nombran tus reglas. Consulta [Declarado ya reconocido o resuelto](/docs/incidents/declaring-incidents#declarado-ya-reconocido-o-resuelto).

Un incidente, una alerta, un episodio o un evento de mantenimiento con un canal propio tiene **Abrir en Slack** en la cabecera de su página en OneUptime, junto a sus botones de estado. Abre ese canal en una pestaña nueva, en la aplicación de Slack o en el navegador. Un registro con dos canales propios los lista a ambos bajo el botón. Un registro con canales tanto en Slack como en Microsoft Teams tiene en su lugar un único botón **Abrir canal**, que los lista todos. Los canales existentes en los que publican tus reglas no se ofrecen.

Un canal sigue siendo legible: cada evento se publica una vez, y el primer estado de un registro va en el mensaje que anuncia el registro, no en un mensaje aparte. Una ejecución de una política de guardia es un solo mensaje que se edita a medida que la ejecución escala: a quién se avisó, cuántas veces y cómo, a quién no y por qué, y quién lo reconoció. Solo se publica un mensaje nuevo cuando alguien tiene que actuar: una regla de escalado no llegó a nadie, o la ejecución terminó sin que nadie lo reconociera. A alguien cuya cuenta de Slack no está conectada a OneUptime se le añade mediante la cuenta de Slack que tiene su dirección de correo electrónico. A quien OneUptime no encuentra de ninguna de las dos maneras, o a un invitado de Slack, no se le puede añadir a un canal; OneUptime lo dice una vez por canal, en un solo mensaje que los nombra a todos y se edita cuando la lista crece. Envíales el enlace **Connect Slack account** de ese mensaje para que conecten su cuenta en un solo paso. Que se avisó a los propietarios del registro o a los suscriptores de la página de estado queda en su feed en OneUptime.

El mensaje que anuncia un incidente, una alerta, un episodio o un evento de mantenimiento también dice, encima de sus botones, quién se ocupa de él: quién es su propietario y, en un incidente, quién tiene cada rol de incidente, las alertas vinculadas a él y la regla de incidentes de alertas que lo declaró. Se edita cuando cambia alguno de ellos. Lo que el registro tiene al empezar se dice ahí, no otra vez en mensajes aparte: un incidente declarado a partir de una alerta, con una regla de propietario y un Incident Commander, es un solo mensaje en su canal, no uno para la alerta, otro para los propietarios y otro para el rol. Un rol, un propietario o una alerta que llega después se publica como una actualización. El feed del registro en OneUptime guarda una entrada de cada uno.

Para incidentes, alertas, episodios y mantenimientos programados publicados en canales existentes, active **Publicar las actualizaciones posteriores en un hilo** en el paso **Actualizaciones** de la regla para mantener las actualizaciones de cada registro como respuestas bajo su primer mensaje. Active **Mostrar también las actualizaciones clave en el canal** para reflejar además las actualizaciones clave y las alarmas de guardia en el canal mientras permanecen en el hilo. Fijar o reaccionar a una respuesta dentro de uno de esos hilos guarda la nota en el registro correspondiente.

**Ajustes del proyecto** > **Espacio de trabajo** > **Slack** lista los canales que OneUptime ve, con **Enviar prueba** junto a cada uno. OneUptime se une por sí mismo a un canal público la primera vez que publica en él. Un canal privado solo aparece en la lista, y solo puede recibir publicaciones, después de invitar a la app de OneUptime en Slack.

Una regla de notificación puede pertenecer a equipos. **Equipos responsables**, en **Más campos**, la reserva a los equipos que elija: solo sus miembros y los Administradores del proyecto pueden editarla o eliminarla, y todos los demás que ven las reglas la ven en modo de solo lectura. Consulte [Reglas que pertenecen a equipos](/docs/permissions/index#reglas-que-pertenecen-a-equipos).

### Temas de canal

Un canal que una regla crea para un incidente, una alerta, un episodio o un evento de mantenimiento dice en su tema, junto a su nombre, en qué punto está el registro: su gravedad, su estado, su Incident Commander y su título, por ejemplo "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike". Los nombres son los de su proyecto: sus gravedades, sus estados y el nombre de su rol de incidente principal. El tema de una alerta no nombra a ningún Incident Commander, y el de un evento de mantenimiento dice su estado y su título. Un título demasiado largo para el tema se acorta. OneUptime establece el tema antes de que nadie se una al canal y lo cambia unos segundos después de que cambie alguno de ellos, una sola vez para los cambios hechos a la vez; Slack anota cada cambio en el canal. Un tema que alguien establece en Slack es suyo: OneUptime lo deja como está hasta que se borre. Un canal archivado cuando su registro se resuelve conserva el tema que tenía. Para dejar el tema a las personas, desactive **Mantener actualizado el tema del canal** en **Más campos**, en el paso **Destino** de la regla.

### Descripciones en los mensajes

El mensaje que anuncia un registro incluye su descripción, y también el mensaje que dice que la descripción se editó. Si sus descripciones son largas, elija cuánto de ellas publica una regla: **Descripción en los mensajes**, en **Más campos** del paso **Actualizaciones** de la regla, o del paso **Destino** en la regla de un monitor.

| Opción | Lo que lee el canal |
| --- | --- |
| **Descripción completa** | Toda, tal como está escrita en OneUptime. Una regla nueva empieza con ella. |
| **Primeras líneas** | Las primeras 5 líneas, hasta 300 caracteres, y un enlace a la página del registro, donde está el resto. |
| **Sin descripción** | Todo lo demás del mensaje: el título, la gravedad, el estado, quién se ocupa y los botones. |

La opción solo afecta a la descripción: la causa raíz y las notas de remediación siguen en el mensaje, y los botones, las reacciones y los hilos funcionan igual. Cuando dos reglas publican un registro en el mismo canal, el canal recibe la más larga de las dos. La página del registro y su feed en OneUptime siempre tienen la descripción entera. Las reglas de SLO y de casos de seguridad no tienen esta opción, porque sus mensajes no llevan descripción.

En una regla creada a través de la API o con Terraform, la opción es `descriptionToPost`: `Full`, `FirstLines` o `None`. Una regla que no la tiene publica la descripción completa.

Para escribir un mensaje con sus propias palabras, haga que un flujo de trabajo lo publique cuando se crea un registro: consulte [Slack](/docs/workflows/components#slack). Un mensaje así no tiene los botones **Acknowledge** y **Resolve**, así que conserve una regla para ellos.

### Mensajes de guardia

En cada relevo, los canales de una política de guardia se enteran de quién está de guardia, en una línea:

> 📞 @ana is now on call for Payments until tomorrow at 5:50 PM, then @bob.

- Payments enlaza a la política en OneUptime. Cuando la política avisa a más de una programación, la línea también nombra la programación: Payments (Primary).
- A una persona se la nombra por su nombre de Slack cuando ha conectado su cuenta de Slack a OneUptime, y por su nombre en OneUptime hasta entonces, en cada línea de guardia: relevos, sustituciones y personas añadidas a la política o quitadas. A alguien invitado que aún no se ha unido al proyecto se le nombra por el nombre escrito con su invitación, o como "someone who hasn't joined the project yet", nunca por su dirección de correo, aquí y en el feed de la política. A quien no tiene nombre en OneUptime se le nombra por la parte de su dirección de correo anterior a la @. Las horas se muestran en la zona horaria de cada lector.
- Cuando varias reglas de escalado de la política avisan a la misma programación, cada relevo se publica una vez, no una vez por regla.

Una regla publica lo que eligió en su paso **Actualizaciones**, y una regla nueva empieza con **Solo actualizaciones clave**: quién está de guardia ahora, y cuándo no hay nadie. Lo mismo ocurre con una regla creada a través de la API o con Terraform que omite `updatesToPost`: envía `"updatesToPost": null` para todas las actualizaciones. Una edición que omite `updatesToPost` conserva las actualizaciones que publica la regla.

| Actualización | Lo que oye el canal |
| --- | --- |
| **Quién está de guardia ahora** | La línea de arriba, en cada relevo, y cuando la persona de guardia se une al proyecto durante su turno: "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Y cuando empieza una sustitución y quien cubre aún no se ha unido al proyecto, porque entonces la persona ausente sigue de guardia: "📞 @ana is still on call for Payments until tomorrow at 5:50 PM. Ivy was to cover for @ana until tomorrow at 9:00 AM, but hasn't joined the project yet." |
| **Quién está de guardia después** | Quién toma el relevo en el próximo cambio de turno, y cuándo: al final de esa línea, o en una línea propia para una regla que no publica quién está de guardia ahora. Cuando la siguiente persona aún no se ha unido al proyecto, nadie toma el relevo, y la línea dice por qué: "📞 @ana is now on call for Payments until tomorrow at 5:50 PM, then nobody: Ivy is next but hasn't joined the project yet." |
| **Nadie de guardia** | Una programación que se queda sin nadie de guardia, de modo que las alertas que le llegan no avisan a nadie: "⚠️ Nobody is on call for Payments until tomorrow at 5:50 PM, when @bob takes over." También el turno de alguien que aún no se ha unido al proyecto, porque nada le avisa hasta que lo haga: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." |
| **Sustituciones de usuarios** | Una sustitución añadida, modificada o retirada: quién está ausente y quién cubre. |
| **Cambios en la política** | Programaciones, personas y equipos añadidos a sus reglas de escalado o quitados. |
| **Propietarios** | Propietarios añadidos y quitados. |

Un canal recibe un solo mensaje por relevo, aunque dos reglas publiquen en él. Una regla de guardia guardada antes de que las reglas eligieran sus actualizaciones las publica todas, como antes.

Un nombre no notifica a nadie, así que un canal que recibe cada relevo no recibe un aviso en cada uno. Para notificar a la persona que entra de guardia, activa **Mencionar a la persona que entra de guardia** en el paso **Actualizaciones** de la regla: la línea del relevo la menciona entonces, una vez que haya conectado su cuenta de Slack a OneUptime. Quien va después nunca se menciona, ni nadie que no haya conectado su cuenta. El interruptor aparece mientras la regla publica **Quién está de guardia ahora**, y está desactivado en una regla nueva.

## Quién está en el canal de un registro

Un incidente, una alerta, un episodio o un evento de mantenimiento con un canal de Slack propio tiene una tarjeta **Canal de Slack** en su página de OneUptime. La tarjeta muestra el canal, como un enlace que lo abre en Slack, si es privado y quién está en él, tú primero. Desde la tarjeta, sin un administrador de Slack:

- **Unirse al canal** te añade, cuando no estás en el canal.
- **Añadir personas** abre una lista de las personas y los equipos del proyecto: elige una persona para añadirla, o un equipo para añadir a todos sus miembros.

La app de OneUptime los añade, igual que añade a las personas del canal de una regla. La app se queda en los canales que crea, así que esto también funciona con un canal privado que todos han abandonado.

- **Quién puede añadir personas.** Quien puede editar el registro: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de incidentes** e **Miembro de incidentes** para un incidente, o **Edit Incident** en un rol personalizado, y el mismo permiso para una alerta, un episodio o un evento (**Edit Alert**, por ejemplo). Los demás ven quién está en el canal y cómo entrar.
- **A quién se puede añadir.** A alguien que OneUptime encuentre en Slack: por la cuenta de Slack que conectó, o si no, por la dirección de correo electrónico que Slack tiene de esa persona. La tarjeta nombra a quien no pudo añadir, y por qué, como un invitado al que Slack deja fuera del canal.
- **Qué queda registrado.** A quién se añadió, y quién lo hizo, en el feed del registro (**Miembro añadido al canal**) y en **Ajustes del proyecto** > **Notificaciones** > **Registros de notificación**, en la pestaña **Espacio de trabajo**.
- **Sacar a alguien.** OneUptime solo añade personas: saca a alguien del canal en Slack.

## Probar una regla

**Probar regla** en la fila de una regla publica un mensaje de prueba de esa regla en los canales que nombra, para que lo veas llegar. **Notificación de prueba enviada** dice dónde mirar cuando la prueba salió, y **La prueba falló** dice por qué cuando no. Si la regla crea un canal para cada evento, la prueba también crea uno real, con el prefijo de la regla y cinco letras al azar, como `prod-abcde`, y te invita a él: el diálogo lo dice antes de que se ejecute la prueba. El canal se queda después de la prueba; archívalo en Slack cuando termines.

Como **Enviar prueba** junto a un canal en **Ajustes del proyecto** > **Espacio de trabajo** > **Slack**, necesita permiso para crear reglas de notificación: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de ajustes**, **Miembro de ajustes**, o **Create Workspace Notification Rule** y **Read Workspace Notification Rule** en un rol personalizado. Para alguien que solo puede ver las reglas, como un **Visor**, **Probar regla** está bloqueado, y su descripción emergente dice lo que hace falta; la API rechaza su prueba con "You do not have permission to send test notifications in this project." En OneUptime Cloud, probar una regla requiere el plan **Growth**, igual que añadir una.

En OneUptime Cloud, **Enviar prueba** junto a un canal también requiere el plan **Growth**, porque publicar en un canal es lo que hacen las reglas y los resúmenes. **Enviar prueba ahora** en un resumen necesita permiso para crear resúmenes (**Create Workspace Notification Summary** y **Read Workspace Notification Summary** en un rol personalizado) y, en OneUptime Cloud, el plan **Growth**; para cualquier otra persona está bloqueado, y su descripción emergente dice lo que hace falta. Un cliente MCP conectado con acceso de solo lectura no puede enviar ninguna prueba.

## Resúmenes

La pestaña **Resumen** de **Incidentes** > **Espacio de trabajo** > **Slack** (y de **Alertas**) publica un resumen periódico en los canales que nombres: cuántos incidentes o alertas hubo, qué tan rápido se reconocieron y resolvieron, y una lista con enlaces. Un incidente, una alerta o un episodio privado cuenta como cualquier otro, pero la lista solo muestra su número con el enlace, como en `INC-7 (private incident)`: no todos en el canal pueden abrirlo. Un resumen nuevo sale cada semana y cubre los últimos 7 días. Deja **Enviar el primer informe a las** vacío y el primero sale a las 09:00 al comienzo de la semana, el día o el mes siguiente; el formulario dice cuándo.

Un resumen sale según el reloj de su **Zona horaria**, que empieza en la tuya. Mantiene allí su hora del día todo el año: uno configurado para las 09:00 en Berlín sigue saliendo a las 09:00 en Berlín después del cambio de horario de verano, y las fechas de su mensaje también son las de Berlín. Mediante la API, envía `timezone` como nombre de zona horaria IANA, como `Europe/Berlin`. Un resumen creado sin zona horaria toma la del perfil de quien lo creó, o UTC cuando lo crea una clave de API.

El formulario de un resumen tiene cuatro pasos: **Información básica** (su nombre y los canales), **Programación**, **Contenido** (**Qué incluir**) y **Filtros** (qué incidentes o alertas cuenta).

**Enviar prueba ahora** en la fila de un resumen lo publica al momento. **Resumen enviado** dice que todos los canales lo recibieron; **La prueba falló** dice cuántos canales no, y lista cada uno bajo su motivo, como un canal que no se encontró. Los canales que recibieron la prueba la conservan. El resultado de cada canal, de una prueba o de un envío programado, es una fila en la pestaña **Espacio de trabajo** de **Ajustes del proyecto** > **Notificaciones** > **Registros de notificación**: **Éxito**, o **Error** con el porqué en **Motivo**. **Último envío** solo avanza cuando al menos un canal recibió el resumen.

## Reglas de notificación por debajo del plan Growth

En OneUptime Cloud, las reglas de notificación y los resúmenes están en el plan **Growth** y superiores. Un proyecto por debajo conserva las reglas y los resúmenes que ya tiene, y siguen publicando en Slack. Por eso la página **Slack** de cada producto (Incidentes, Alertas, Mantenimiento programado, Guardia, Monitores) muestra la nota del plan con ellos debajo (**Reglas de notificación aún configuradas**, **Resúmenes aún configurados**): elimina una regla, o desactiva o elimina un resumen. Añadir o cambiar reglas y resúmenes requiere **Growth**.

## Recibir avisos en Slack

Para recibir avisos por mensaje directo cuando estás de guardia, añade Slack como uno de tus métodos de notificación:

:::steps
1. Conecta tu propia cuenta de Slack (consulta [Conectar Slack](#conectar-slack)).
2. Ve a **Ajustes de usuario** > **Métodos de notificación**, abre la pestaña **Aplicaciones del espacio de trabajo** y haz clic en **Añadir cuenta de Slack**.
3. Haz clic en **Enviar mensaje de prueba** en su fila. El mensaje llega a tus mensajes directos de Slack.
:::

Al añadirlo, entra de inmediato en tus reglas de guardia, así que a partir de entonces los avisos te llegan en Slack. Cambia qué avisos recibe en **Ajustes de usuario** > **Cómo contactarme**.

## Guardar mensajes como notas

Reacciona a un mensaje en el canal de un incidente, una alerta, un episodio o un evento de mantenimiento, y OneUptime lo guarda como nota en ese registro y lo confirma con una respuesta en el hilo:

| Reacción | Se guarda como |
| --- | --- |
| 📌 Un emoji de chincheta, o el propio **Pin to channel** de Slack | Una nota privada, que solo puede leer quien puede ver el registro |
| 📢 Un emoji de megáfono o altavoz | Una nota pública, mostrada en la página de estado. Solo incidentes y eventos de mantenimiento. En un incidente privado, una nota privada, y la confirmación dice por qué. Cuando las notas públicas del proyecto necesitan aprobación, se muestra una vez aprobada, y la confirmación dice a quién espera: consulta [Aprobación de notas públicas](/docs/incidents/notes-owners-and-feed#aprobación-de-notas-públicas). |

La nota conserva el mensaje tal como lo mostraba Slack: su formato, sus enlaces y su código, las personas y los canales que menciona por su nombre, y sus archivos e imágenes como enlaces a ellos. Una nota pública deja fuera los archivos y las imágenes, ya que solo se abren para tu equipo.

Son las palabras de quien escribió el mensaje: su nombre de OneUptime si su cuenta de Slack está conectada y, si no, el nombre que muestra Slack. Una nota privada se coloca en la cronología en el momento en que se publicó el mensaje, por mucho después que se guarde. Una nota pública se coloca cuando se guarda, que es cuando la muestra la página de estado. La cronología dice quién la guardó. La nota no se vuelve a publicar en el canal, donde el mensaje ya está.

La nota se guarda como tú, con tus permisos. Si tu cuenta de Slack aún no está conectada, OneUptime te pide que la conectes, en un mensaje que solo ves tú, con un botón que guarda el mensaje en cuanto lo hagas. Un mensaje se guarda solo una vez, reaccione quien reaccione.

## El comando /oneuptime

OneUptime tiene un solo comando en Slack, `/oneuptime`. La palabra que escribes después indica qué hacer; cualquier otra cosa después es una pregunta para OneUptime AI.

| Comando | Qué hace |
| --- | --- |
| `/oneuptime help` | Lista los comandos, con ejemplos. |
| `/oneuptime incident [title or number]` | Abre el formulario de incidente, con el título rellenado. El número de un incidente, como `42` o `INC-42`, muestra en cambio ese incidente: consulta [Gestionar un incidente desde Slack](#gestionar-un-incidente-desde-slack). |
| `/oneuptime maintenance [title]` | Abre el formulario de mantenimiento programado, con el título rellenado. |
| `/oneuptime oncall` | Lista quién está de guardia ahora mismo en cada programación de guardia que puedes ver, hasta cuándo y quién va después. |
| `/oneuptime page [who] [message]` | Avisa a las personas que mencionas con @ sobre tu mensaje, o abre un formulario para elegir a quién avisar. Consulta [Avisar a alguien desde Slack](#avisar-a-alguien-desde-slack). |
| `/oneuptime ask [question]`, o cualquier pregunta | OneUptime AI responde sobre tus registros, trazas, métricas, incidentes y monitores. |

Las respuestas a `help` y `oncall` son mensajes que solo ves tú, debajo del comando. Una primera palabra que parece un comando mal escrito, como `incidnet`, recibe el comando al que se parece, no una respuesta de OneUptime AI. Los formularios de incidentes y mantenimientos actúan como tú: consulta [Crear incidentes y mantenimientos desde Slack](#crear-incidentes-y-mantenimientos-desde-slack).

> [!NOTE]
> `/oneuptime incident` y `/oneuptime maintenance` sustituyen a `/incident` y `/maintenance`, que podían chocar con comandos del mismo nombre de otras apps de Slack. Una app de Slack creada a partir de un manifiesto anterior los conserva, y abren los mismos formularios, hasta que se actualiza: consulta [Apps creadas a partir de un manifiesto antiguo](/docs/self-hosted/slack-integration#apps-creadas-a-partir-de-un-manifiesto-antiguo).

## El inicio de OneUptime en Slack

Abre OneUptime en **Apps**, en la barra lateral de Slack: su pestaña **Home** muestra lo que pasa en el proyecto, tal como puedes verlo, y se vuelve a leer cada vez que la abres.

- **Tu guardia.** Las programaciones de guardia en las que estás de guardia ahora, y hasta cuándo, o si no tu próximo turno.
- **Lo que está abierto.** Los incidentes y alertas abiertos más recientes que puedes leer, cada uno con un enlace a su página en OneUptime.
- **Sus botones.** **Declare incident**, **Schedule maintenance** y **Page someone** abren los mismos formularios que `/oneuptime incident`, `/oneuptime maintenance` y `/oneuptime page`, y **Who's on call** responde como `/oneuptime oncall`.

El inicio lee como tú, así que necesita tu propia cuenta de Slack conectada. Mientras no lo esté, el inicio muestra un botón **Connect Slack account**, y te muestra tu inicio en cuanto la hayas conectado.

En un espacio de trabajo de Slack conectado a más de un proyecto, el inicio muestra un proyecto cada vez. Si tu cuenta de Slack está conectada en dos o más de ellos, el menú **Switch project**, junto al nombre del proyecto, enumera los demás de los que eres miembro. Elige uno para ver su inicio, y a partir de entonces el inicio se abre en él, mientras sigas siendo miembro allí. Hasta que elijas uno, muestra el de tus proyectos que se conectó primero a Slack.

Cuando alguien añade OneUptime a un canal, publica allí un saludo: cómo hacerle una pregunta y dónde añadir una regla de notificación que publique en el canal. La primera vez que abres su pestaña **Messages**, te da allí la bienvenida: qué hace en Slack y cómo empezar.

## Preguntar a OneUptime AI desde Slack

Pregunta por tus registros, trazas, métricas, incidentes y monitores en lenguaje natural. Menciona a OneUptime con @ en un canal, o envíale un mensaje directo, y responde en el hilo. `/oneuptime ask which monitors are down?` publica su respuesta en el canal. Ambos requieren tu propia cuenta de Slack conectada y la IA activada para el proyecto. Las respuestas en Slack solo leen: si le pides un cambio, OneUptime AI te dice cómo hacerlo desde Slack, por ejemplo con `/oneuptime incident` o con los botones de los mensajes de OneUptime, o enlaza a Preguntar a la IA para todo lo demás. Si preguntas en el canal propio de un incidente o de una alerta, responde sobre ese incidente o esa alerta. También puede leer con los [servidores MCP externos](/docs/ai/external-mcp-servers#en-slack-y-microsoft-teams) de tu proyecto, en la medida en que pueda hacerlo tu cuenta de OneUptime conectada: solo con sus herramientas que leen. Consulta [Preguntar a la IA](/docs/ai/ask-ai).

OneUptime solo responde a lo que va dirigido a él.

- **En tu propia conversación, basta con responder.** Una pregunta que haces en un canal, no en un hilo, inicia una conversación en el hilo que queda debajo: responde allí para seguir preguntando sin volver a mencionar a OneUptime, y cualquier otra persona se une mencionándolo.
- **En cualquier otro hilo, menciona a OneUptime.** Debajo del mensaje de un incidente, por ejemplo, menciónalo cada vez: lo que las personas se escriben entre sí allí no recibe respuesta.
- **Si tu cuenta de Slack no está conectada.** OneUptime te pide una vez en cada conversación que la conectes, en un mensaje que solo tú ves, con un botón **Connect Slack account**.

## Crear incidentes y mantenimientos desde Slack

`/oneuptime incident` y `/oneuptime maintenance` abren un formulario que rellenas y envías como tú mismo: como la cuenta de OneUptime a la que está conectada tu cuenta de Slack (consulta [Conectar Slack](#conectar-slack)), con los permisos de esa cuenta en el proyecto. Si tu cuenta de Slack no está conectada, o tu cuenta de OneUptime ya no es miembro del proyecto, OneUptime te dice qué hacer donde ejecutaste el comando, en un mensaje que solo tú ves, y no se abre ningún formulario. Los atajos **Create New Incident** y **Create Scheduled Event** abren los mismos formularios. Cuando envías uno, OneUptime confirma lo que creaste en el canal desde el que abriste el formulario, o, para un formulario abierto desde la pestaña **Home** de la aplicación o un atajo, donde no hay canal, en la pestaña **Messages** de la aplicación.

- **Quién puede usarlos.** Las personas que pueden declarar un incidente o crear un evento de mantenimiento en OneUptime: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de incidentes** e **Miembro de incidentes** para un incidente (**Create Incident** en un rol personalizado), y **Administrador de mantenimiento programado** y **Miembro de mantenimiento programado** para un evento (**Create Scheduled Maintenance**). A cualquier otra persona se le avisa donde lo ejecutó, y no se abre ningún formulario.
- **Qué ofrece un formulario.** Cada lista — gravedades, monitores, estados de monitor, políticas de guardia y etiquetas — contiene lo que puedes leer, igual que la misma lista en OneUptime: con un rol limitado a algunas etiquetas, los monitores y las políticas de guardia que llevan esas etiquetas. Una lista que no puedes leer en absoluto se omite del formulario. Las políticas de guardia archivadas nunca se ofrecen.
- **De qué trata el incidente.** En el formulario de incidente, **Affected Resources** busca entre los hosts, dispositivos de red, clústeres, bases de datos, recursos en la nube y servicios del proyecto mientras escribes, entre los que puedes leer, y vincula al incidente los que eliges: OneUptime AI investiga y corrige aquello a lo que está vinculado un incidente (consulta [Sobre qué incidentes actúan las correcciones de un clúster](/docs/ai/ai-sre#sobre-qué-incidentes-actúan-las-correcciones-de-un-clúster)). El formulario omite el campo cuando no puedes leer ninguno de ellos, o cuando el proyecto no tiene ninguno. Los monitores solo se vinculan cuando los eliges en la lista de monitores del formulario, como dice esa lista: un monitor vinculado a un incidente que declaras pausa sus comprobaciones hasta que el incidente se resuelve, salvo que esté configurado para mantener el monitoreo durante los incidentes (consulta [Monitoreo mientras un incidente está abierto](/docs/incidents/declaring-incidents#monitoreo-mientras-un-incidente-está-abierto)). El mensaje que dice que el incidente se creó nombra a qué está vinculado. Un recurso que elegiste y que ya no se puede vincular (eliminado, archivado o que ya no puedes ver) se omite, y solo a ti se te avisa.
- **En el canal propio de una alerta.** En el canal que OneUptime creó para una alerta, mientras la alerta está abierta, el formulario dice que el incidente se declara desde esa alerta, y empieza con el título de la alerta y los recursos a los que está vinculada que puedes ver. El incidente se vincula a la alerta, como uno declarado desde la página de la alerta, los propietarios de la alerta también son sus propietarios, y el incidente de una alerta privada también es privado. Cuando no puedes vincular alertas a incidentes, el incidente se declara sin el vínculo, y se te dice por qué.
- **Suscriptores de la página de estado.** El formulario de incidente pregunta **Notify Status Page Subscribers**, justo después de sus monitores, marcada o no según tu proyecto haga empezar la casilla en OneUptime (consulta [Notificaciones a suscriptores](/docs/incidents/settings#notificaciones-a-suscriptores)), y el incidente se declara como la dejes. No se pregunta para el incidente de una alerta privada, que ninguna página de estado muestra. El mensaje que dice que el incidente se creó dice si se notificará a los suscriptores de la página de estado, nombrando las páginas de estado (una que no puedes leer se cuenta, nunca se nombra), o por qué no: la casilla estaba desmarcada, el incidente es privado o no tiene monitores, ninguna página de estado muestra sus monitores, o esas páginas aún no tienen suscriptores. Cuando la casilla estaba desmarcada, también dice cómo avisarles más tarde.
- **En qué estado empieza el incidente.** Un incidente declarado desde el formulario se considera declarado a mano, igual que uno declarado en OneUptime. En un proyecto que hace empezar reconocidos los incidentes declarados a mano, empieza reconocido cuando no eliges ninguna política de guardia, así que no avisa a nadie: el formulario lo dice bajo sus políticas de guardia, y el mensaje que dice que el incidente se creó dice que quedó reconocido al declararse. Elige una política para que se avise a sus personas. Consulta [Incidentes declarados a mano](/docs/incidents/states-and-severities#incidentes-declarados-a-mano).
- **Qué puede nombrar un formulario.** El incidente o el evento se crea con tus propios permisos y se te atribuye. Un monitor, una política de guardia, una etiqueta, una gravedad o un estado que no puedes leer, o uno de otro proyecto, se rechaza como uno que el proyecto no tiene, incluso desde un formulario abierto antes de que cambiara tu acceso, y no se crea nada. OneUptime te dice por qué en el canal, en un mensaje que solo tú ves.

**Execute On-Call Policy** en un incidente, una alerta o un episodio funciona igual: necesita permiso para ejecutar una política de guardia (**Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias**, o **Execute On-Call Policies** en un rol personalizado) y para leer ese incidente, alerta o episodio, y ofrece las políticas de guardia activas que puedes leer, para elegir una o varias. Cada política que elijas avisa a sus personas hasta que una de ellas responda o el incidente, la alerta o el episodio se resuelva, aunque alguien ya lo haya reconocido, y el formulario lo dice bajo su lista. Si una no puede iniciarse, las demás se inician igualmente, y un mensaje que solo tú ves la nombra, con el motivo.

## Avisar a alguien desde Slack

`/oneuptime page @nawaz The checkout API is throwing 500s` avisa a Nawaz de inmediato. Recibe una llamada, un SMS, una notificación push o un correo electrónico, como dice su «Cómo contactarme», y cada uno le dice quién le avisó, mediante qué equipo o programación, y tu mensaje. Dónde ejecutas el comando decide de qué trata el aviso:

- **En el canal propio de un incidente o de una alerta**, el que OneUptime creó para él, el aviso trata de ese incidente o esa alerta, y no se crea nada nuevo. Allí el mensaje es opcional: basta con `/oneuptime page @nawaz`. Las personas a las que avisas reciben avisos hasta que una de ellas responde, desde el aviso o reconociendo el incidente o la alerta; que otra persona lo reconozca no detiene el aviso, y resolverlo sí.
- **En cualquier otro lugar**, como otro canal, un mensaje directo, la pestaña **Home** de la app o el canal de un incidente o una alerta ya resueltos, OneUptime crea una alerta cuyo título es tu mensaje, y avisa hasta que alguien reconoce la alerta. Lo dice el formulario, y también la respuesta que solo tú ves antes de que se avise a nadie.
- **A quién se avisa de inmediato.** A las personas que mencionas con @, y a quienes están de guardia en las programaciones que sigue un grupo de usuarios que mencionas con @ (consulta [Grupos de usuarios de guardia](#grupos-de-usuarios-de-guardia)), cuando un mensaje las sigue, o sin mensaje en el canal propio de un incidente o de una alerta. OneUptime identifica a una persona por la cuenta de OneUptime a la que está conectada su cuenta de Slack, o si no, por la dirección de correo electrónico que Slack tiene de ella. Nunca se avisa a nadie de fuera del proyecto.
- **Todo lo demás abre un formulario.** Sin nadie mencionado con @, sin mensaje donde el aviso lo necesita, con `@here`, con un grupo de usuarios que no sigue ninguna programación de guardia que puedas ver, o con una persona que OneUptime no puede identificar, se abre el formulario **Page someone** con lo que escribiste ya rellenado, y dice a quién no pudo elegir. En el canal propio de un incidente o de una alerta, se abre con ese incidente o esa alerta. Elige personas, un equipo, una programación de guardia, que avisa a quien esté de guardia en ella ahora, o una política de guardia, que avisa mediante sus reglas de escalado, y envíalo. Un nombre que escribes primero, como en `/oneuptime page Primary The disk is full`, elige la programación, el equipo o la política con ese nombre.
- **Dónde se muestra.** El canal muestra el aviso como un solo mensaje, que se mantiene al día: a quién se avisó y cómo, cada equipo por su nombre con sus personas detrás, tu mensaje, y quién lo reconoció. Donde OneUptime no puede publicar, como en un canal privado al que no se le ha invitado, un mensaje que solo tú ves dice a quién se avisó, con un enlace al incidente o a la alerta.
- **Quién puede avisar.** En el canal propio de un incidente o de una alerta, quien pueda ejecutar una política de guardia (**Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias**, o **Execute On-Call Policies** en un rol personalizado) y leer ese incidente o esa alerta. En cualquier otro lugar el aviso crea una alerta, así que requiere además permiso para crearla: **Propietario del proyecto**, **Administrador del proyecto** y **Miembro del proyecto**, o **Miembro de guardias** junto con **Miembro de alertas** (**Execute On-Call Policies** y **Create Alert** en un rol personalizado). Avisar directamente a personas, a un equipo o a una programación, sin una política de guardia detrás del aviso, requiere además acceso a todas las políticas de guardia del proyecto. A cualquier otra persona se le indica donde ejecutó el comando, y no se avisa a nadie. En OneUptime Cloud, avisar requiere el plan Growth: por debajo de él, OneUptime indica el plan que necesita, y no se avisa a nadie.

Para mantener informadas a unas personas mientras otras responden, avísalas como observadores. En el canal propio de un incidente o de una alerta, escribe `as observers` después de a quién avisar, como en `/oneuptime page @oversight as observers Team Y is on it`, o elige **Observers: keep them informed** en **Page them as** en el formulario. Su aviso dice que son observadores, y reconocerlo solo dice que lo han visto: el incidente o la alerta no se reconoce, no se detiene el aviso de nadie más, y donde se muestra el aviso, dice que se les avisa como observadores. Un aviso sobre algo nuevo necesita que alguien responda, así que en cualquier otro lugar `as observers` se rechaza y no se avisa a nadie.

## Grupos de usuarios de guardia

Mantén un grupo de usuarios de Slack, como `@payments-oncall`, igual a quienes están de guardia en una o varias programaciones de guardia, para que cualquiera pueda mencionarlo con @ y llegar a ellos. OneUptime cambia los miembros del grupo en cada relevo y cada sustitución, y lo comprueba cada 15 minutos.

:::steps
### Conectar un grupo de usuarios a una programación

Abre la programación en **Guardia** > **Programaciones de guardia**. En su tarjeta **Grupos de usuarios de Slack**, haz clic en **Conectar grupo de usuarios** y elige uno de los grupos de usuarios de tu espacio de trabajo, o **Crear un grupo de usuarios nuevo** con un nombre y un identificador. Sus miembros se sustituyen al instante por quienes están de guardia.

### Conectarlo también a la programación secundaria

Para un grupo que tenga a la guardia principal y a la secundaria, conecta el mismo grupo en la página de la programación secundaria. Un grupo puede seguir cualquier número de programaciones.
:::

- **Qué muestra la tarjeta.** Quién está ahora en cada grupo, las otras programaciones que sigue y si está **Al día**. Quien está de guardia pero no puede entrar en el grupo aparece con el motivo: OneUptime encuentra a una persona por su cuenta de Slack conectada, o si no, por la dirección de correo electrónico que Slack tiene de ella, y Slack deja a los invitados fuera de los grupos de usuarios.
- **Nadie de guardia.** Slack no puede mantener un grupo de usuarios vacío, así que OneUptime desactiva el grupo hasta que alguien esté de guardia, y luego lo vuelve a activar.
- **Avisar al grupo.** `/oneuptime page @payments-oncall The checkout API is down` avisa a quienes están de guardia en las programaciones que sigue el grupo. Consulta [Avisar a alguien desde Slack](#avisar-a-alguien-desde-slack).
- **Qué necesita Slack.** Los grupos de usuarios están en los planes de pago de Slack, y un espacio de trabajo puede dejar que solo sus propietarios y administradores los cambien: la tarjeta dice cuál de los dos, y qué hacer. Si Slack se conectó antes de que OneUptime pudiera mantener grupos de usuarios, vuelve a conectarlo una vez en **Ajustes del proyecto** > **Espacio de trabajo** > **Slack**.
- **Quién puede conectar uno.** Los roles que pueden editar programaciones: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias**, o **Edit On-Call Schedule** en un rol personalizado. En OneUptime Cloud, conectar uno requiere el plan **Growth**.
- **En una organización de Slack Enterprise.** Cuando OneUptime está añadido a dos o más de sus espacios de trabajo, **Conectar grupo de usuarios** pregunta primero en qué **Espacio de trabajo de Slack** está el grupo y luego lista los grupos de usuarios de ese espacio de trabajo. La tarjeta nombra el espacio de trabajo de cada grupo, y OneUptime mantiene el grupo al día allí.
- **Desconectar.** OneUptime deja de cambiar el grupo. El grupo y sus miembros se quedan en Slack tal como están.

## Gestionar un incidente desde Slack

El mensaje de un incidente tiene cuatro botones, **Acknowledge Incident**, **Resolve Incident**, **Add Note** y **View Incident**, y el resto en su menú, el botón de tres puntos que va después:

| Elemento del menú | Qué hace |
| --- | --- |
| **Change Severity** | Establece la gravedad del incidente. |
| **Change Incident State** | Pasa el incidente a un estado posterior. |
| **Assign Role** | Da a alguien un rol en el incidente, como **Incident Commander**. Un rol para una sola persona pasa a esa persona. |
| **Page Someone** | Avisa a personas, a un equipo, a quien esté de guardia en una programación o a una política de guardia sobre el incidente, con un mensaje opcional. Todas las personas a las que avisa, también las de una política, reciben avisos hasta que una de ellas responde o el incidente se resuelve. |
| **Edit Custom Fields** | Establece los campos personalizados del incidente, cada uno rellenado con lo que tiene el incidente. Un campo que se deja vacío se borra. |

`/oneuptime incident 42` muestra el incidente 42, con estos botones y su menú, en un mensaje que solo ves tú. Escribe el número como lo muestra OneUptime: `42`, `#42` o `INC-42`. En el canal propio de un incidente, `/oneuptime incident` sin nada más muestra ese incidente.

- **Quién puede usarlos.** Las personas que pueden hacer el mismo cambio en OneUptime. **Change Severity** y **Edit Custom Fields** necesitan permiso para editar el incidente: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de incidentes** e **Miembro de incidentes**, o **Edit Incident** en un rol personalizado. **Assign Role** necesita **Create Incident Member**, y **Edit Incident Member** para pasar un rol de una sola persona. **Page Someone** necesita lo mismo que **Execute On-Call Policy**. A cualquier otra persona se le dice por qué, y no se abre ningún formulario.
- **Qué ofrecen los formularios.** Lo que puedes leer en el proyecto. Un campo personalizado copiado del monitor del incidente queda fuera, porque se volvería a copiar, y un formulario admite 40 campos: edita el resto en OneUptime.
- **Qué pasa.** El formulario se cierra y el cambio se hace como tú, como en OneUptime: el feed del incidente, y con él los canales del incidente, dicen qué cambió, cada campo personalizado con su nuevo valor. Un valor que no encaja en su campo, como texto para un número, se indica debajo del campo, y el formulario sigue abierto. **Page Someone** dice a quién se avisó, o por qué no se avisó a nadie; un incidente que ya está resuelto no avisa a nadie.
- **Mensajes publicados antes del menú.** Conservan su botón **Execute On-Call Policy**, y sigue funcionando: **Page Someone** también avisa a una política de guardia. Las alertas y los episodios conservan el suyo.

## Actuar sobre incidentes, alertas y eventos desde Slack

Los botones de los mensajes de OneUptime en Slack también actúan como tú: como la cuenta de OneUptime a la que está conectada tu cuenta de Slack, con los permisos de esa cuenta en el proyecto. **Acknowledge**, **Resolve**, **Change State**, **Add Note** y **Execute On-Call Policy** en un incidente, una alerta o un episodio, y **Mark as Ongoing**, **Mark as Complete**, **Change State** y **Add Note** en un evento de mantenimiento, hacen cada uno el cambio que hace la misma acción en OneUptime, y se te atribuye allí: la línea de tiempo de estados y el feed del registro muestran que cambiaste su estado, y la nota es tuya. Una nota guardada desde un mensaje con una reacción con emoji se publica del mismo modo.

- **Quién puede usarlos.** Las personas que pueden hacer el mismo cambio en OneUptime. Reconocer, resolver o cambiar el estado de un incidente necesita permiso para cambiar su estado: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de incidentes** e **Miembro de incidentes**, o **Create Incident State Timeline** en un rol personalizado. Una alerta, un episodio o un evento de mantenimiento necesita el mismo permiso para su propio tipo (**Create Alert State Timeline**, por ejemplo), y una nota necesita permiso para publicar ese tipo de nota. A cualquier otra persona se le avisa, y nada cambia.
- **Qué registros.** Los que puedes leer, como en OneUptime: con un rol limitado a algunas etiquetas, los incidentes, alertas, episodios y eventos que las llevan. Un botón en cualquier otro registro dice por qué, y nada cambia: en un incidente al que no llega tu rol, "your access in this project does not include this incident. Ask a Project Admin for access to it."; en un incidente privado del que no eres responsable, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; y en uno eliminado desde entonces, "the incident was not found. It may have been deleted." En OneUptime Cloud, un cambio que el plan del proyecto no incluye se rechaza indicando el plan que necesita.
- **Qué ofrece Change State.** Los estados que puedes leer y a los que el registro puede pasar a continuación, en el orden del proyecto: ninguno anterior al estado en que está, tanto para un episodio como para un incidente, una alerta o un evento de mantenimiento, ya que un cambio de estado nunca hace subir un registro en su lista (consulta [El orden es una restricción real](/docs/incidents/states-and-severities#el-orden-es-una-restricción-real-no-una-preferencia-de-visualización)). Un estado que es [solo para algunas etiquetas](/docs/incidents/states-and-severities#limitar-un-estado-a-algunos-incidentes) se omite cuando el registro no tiene ninguna de ellas. Si no puedes leer ninguno, se te dice "No incident states are available to you in this project. Ask a Project Admin for access to them."; si el registro está en el último estado que puede alcanzar, se te dice "There is no later state to move this incident to." Ninguno de los dos abre un formulario vacío.
- **Add Note en un incidente o episodio privado.** Un incidente o episodio privado no admite notas públicas, así que su formulario no pide tipo de nota y añade una nota privada. Un formulario abierto antes de que se hiciera privado también añade una nota privada, y lo dice. Consulta [Los incidentes privados solo admiten notas privadas](/docs/incidents/notes-owners-and-feed#los-incidentes-privados-solo-admiten-notas-privadas).
- **Dónde recibes la respuesta.** Debajo del mensaje que tiene el botón, en un mensaje que solo tú ves; por mensaje directo solo si Slack lo rechaza. Un botón pulsado demasiado tarde dice quién llegó primero, y cuándo, por ejemplo "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Si tu cuenta de Slack no está conectada.** La respuesta te pide conectarla, con un botón **Connect Slack account**. El botón abre tus propios ajustes de Slack en OneUptime y conecta tu cuenta en un solo paso, después de que inicies sesión en OneUptime si hace falta. Después, OneUptime termina lo que pulsaste, como tú, y responde debajo del mismo mensaje; para un botón que abre un formulario, o un comando, te pide que lo pulses o lo ejecutes de nuevo. El botón funciona una vez, durante 30 minutos, y solo para la cuenta de Slack que lo pulsó: con la sesión de Slack de otra persona, no conecta nada.

## Aprobar una corrección que propone OneUptime AI

Una corrección que OneUptime AI propone para su aprobación se publica en los canales del incidente o la alerta con sus cambios y tres botones. **Review and approve** abre todo lo que ejecuta la corrección, con **Approve and run**, que ejecuta exactamente eso, como tú. **Dismiss** descarta la corrección, y **View in OneUptime** abre el incidente o la alerta. Actúan como tú, como cada botón de los mensajes de Slack de OneUptime: aprobar requiere permiso para aprobar correcciones en el proyecto y, para una corrección en un clúster o recurso, para editarlo. Una corrección que cambió después de publicarse su mensaje se rechaza, y no se ejecuta nada. Consulta [Aprobar o descartar una corrección desde Slack o Microsoft Teams](/docs/ai/ai-sre#aprobar-o-descartar-una-corrección-desde-slack-o-microsoft-teams).

## Aprobar una nota pública

Cuando las notas públicas de tu proyecto necesitan aprobación y activas Slack para **Aprobación de notas públicas** en tus ajustes de notificaciones, cada nota pública que espera un paso que tú apruebas llega a tus mensajes directos con OneUptime: quién la envió, el paso que espera, la nota y tres botones. **Approve** la aprueba para ese paso; en el último paso se llama **Approve and publish** y la nota se publica al instante. **Reject** abre un formulario que pregunta **Why are you rejecting it?**: el motivo es obligatorio y el autor de la nota lo ve. **View in OneUptime** abre la nota. Los botones actúan como tú, con las mismas reglas que en OneUptime: debes figurar en el paso, tú o a través de un equipo, y no puedes decidir sobre una nota que enviaste ni aprobar dos pasos de la misma nota. Se te responde en un mensaje que solo tú ves. Una pulsación después de que otra persona decidiera, o después de que la nota o sus pasos cambiaran, no decide nada y dice qué pasó. Una vez decidida la nota, el mensaje de cada aprobador sobre ella, incluido el tuyo, cambia para decir qué pasó: aprobada para su paso y a quién espera ahora, publicada, rechazada, cambiada o enviada de nuevo para su aprobación, publicada sin aprobación o eliminada. Conserva **View in OneUptime**, y **Approve** y **Reject** desaparecen. Si tu cuenta de Slack no está conectada, la respuesta te pide conectarla, y OneUptime aprueba la nota por ti en cuanto lo hagas; para **Reject**, vuelve a pulsarlo. Cuando los pasos de aprobación cambian mientras una nota espera, tu mensaje sobre ella también cambia si la nota ya no espera a tu paso o ya no se te pregunta, y las personas a las que espera ahora reciben su propio mensaje. Consulta [Aprobación de notas públicas](/docs/incidents/notes-owners-and-feed#aprobación-de-notas-públicas).

## Desconectar

- **Desconectar** desvincula solo tu propia cuenta de Slack, y elimina con ella tu método de notificación de Slack.
- **Desinstalar OneUptime de Slack**, en **Ajustes del proyecto** > **Espacio de trabajo** > **Slack**, desconecta el proyecto. OneUptime deja de publicar en Slack, y los menús **Espacio de trabajo** dejan de listarlo. Las reglas de notificación y los resúmenes se conservan para cuando vuelvas a conectar.
- Cuando un administrador de Slack desinstala OneUptime del espacio de trabajo o revoca su acceso, no se desconecta nada en OneUptime. La tarjeta de Slack del proyecto dice **No funciona** al momento, y los Propietarios del proyecto y los Administradores del proyecto reciben un correo. Pulsa **Volver a conectar** en la tarjeta para instalarlo de nuevo: las reglas de notificación y los resúmenes se conservan.

> [!WARNING]
> Desinstalar también desvincula la cuenta de Slack de cada miembro del proyecto, y elimina los métodos de notificación de Slack y los pasos de «Cómo contactarme» que los usaban. Quienes recibían avisos en Slack los reciben en sus otros métodos de notificación hasta que vuelvan a añadir Slack.

## Tus datos de Slack

OneUptime lee de Slack solo lo que necesitan estas funciones, con los permisos que concedes al instalarlo:

- **Mensajes dirigidos a OneUptime.** Un mensaje que lo menciona con @, uno que le envías en un mensaje directo y tus respuestas en una conversación con él, junto con los mensajes anteriores de ese hilo o mensaje directo, para que OneUptime AI pueda responder. Slack también le envía los demás mensajes de los canales en los que está; OneUptime ni los responde ni los guarda.
- **Mensajes que guardas como notas.** Un mensaje al que reaccionas con 📌 o 📢, o que fijas, en el canal de un incidente, una alerta, un episodio o un evento de mantenimiento, guardado como nota en ese registro con el nombre de su autor.
- **Nombres de canales y personas.** Los canales en los que puede publicar, para que puedas elegirlos, los nombres de las personas, para mostrar quién escribió o hizo algo, y quién está en el canal propio de un registro, leído cuando la página del registro lo muestra.
- **Direcciones de correo electrónico.** La dirección de correo electrónico que Slack tiene de una persona, para asociar su cuenta de Slack con su cuenta de OneUptime cuando no la ha conectado: para avisarla, para ponerla en un grupo de usuarios de guardia, para añadirla al canal de un registro o para pedirle que la conecte.
- **Grupos de usuarios.** Los grupos de usuarios de tu espacio de trabajo, para elegir uno para una programación de guardia, y las personas de uno que conectes, para mantenerlo igual a quienes están de guardia.

Lo que OneUptime guarda de todo ello — el nombre del espacio de trabajo, sus canales, las cuentas de Slack que conecta la gente, las notas y los grupos de usuarios — se almacena con tu proyecto. La [Política de privacidad](https://oneuptime.com/legal/privacy) explica cómo trata OneUptime tus datos.

## Solución de problemas

:::details Una regla no publica nada
Comprueba las condiciones de la regla con **Probar regla**: si la prueba llega, las condiciones de la regla no coincidieron con el evento. Si no llega, **La prueba falló** dice por qué. Para un canal privado, invita primero a la app de OneUptime al canal en Slack. Cada mensaje que publica OneUptime, y cada uno que Slack rechazó, aparece en **Ajustes del proyecto** > **Notificaciones** > **Registros de notificación**, en la pestaña **Espacio de trabajo**. Para un mensaje que Slack rechazó, **Motivo** dice por qué y qué hacer.
:::

:::details La tarjeta de Slack o una regla dice «No funciona»
La tarjeta de Slack del proyecto dice **No funciona**, desde cuándo y qué respondió Slack, cuando Slack rechaza todas las publicaciones que OneUptime hace para el proyecto: se desinstaló la app (`app_uninstalled`), se revocó su token (`token_revoked`) o se desactivó el espacio de trabajo (`account_inactive`). Los Propietarios del proyecto y los Administradores del proyecto reciben un correo una vez cada vez que ocurre, y **Salud de la configuración** lo enumera. Pulsa **Volver a conectar** en la tarjeta: las reglas de notificación se conservan y vuelven a publicar en cuanto Slack esté conectado.

Una regla cuyo canal rechaza sus publicaciones dice **No funciona** en su tarjeta y en **Reglas de notificación**, con el canal y lo que respondió Slack: `is_archived`, `channel_not_found` o `not_in_channel`, o `team_access_not_granted` para un espacio de trabajo de tu organización del que se quitó OneUptime. Desarchiva el canal, vuelve a invitar a la app de OneUptime o elige otro canal en la regla. La siguiente publicación que sale allí lo resuelve, y también editar la regla. Que Slack esté ocupado (`ratelimited`, `service_unavailable`) no marca nada.
:::

:::details Falta alguien en el canal de una regla
La tarjeta de la regla dice bajo **Luego** a quién invita la regla. Cada tipo de persona se une a medida que se suma al registro: las personas avisadas cuando se les avisa, el comandante de incidente cuando se le asigna, un propietario cuando se le añade, y quien ya estaba en el registro cuando se creó el canal. A quien OneUptime no encuentra en Slack, ni por la cuenta que conectó ni por su dirección de correo electrónico, no se le puede añadir; OneUptime lo nombra en el canal, con un enlace para conectar su cuenta. Para añadir a alguien ahora, pulsa **Añadir personas** en la tarjeta **Canal de Slack** del registro.
:::

:::details Todos abandonaron un canal privado
Abre el incidente, la alerta, el episodio o el evento en OneUptime y pulsa **Unirse al canal** en su tarjeta **Canal de Slack**, y luego **Añadir personas** para traer de vuelta a los demás. Hace falta permiso para editar el registro, no un administrador de Slack: la app de OneUptime sigue en el canal y es ella quien los añade. Si la tarjeta dice que OneUptime no puede ver el canal, el canal se eliminó o se quitó la app de él: alguien del canal puede volver a añadir la app escribiendo `/invite @OneUptime`.
:::

:::details Slack no se conectó
Cuando Slack te devuelve sin conexión, la página desde la que empezaste dice **Slack no se conectó**, y una frase dice por qué: te falta el permiso, el enlace ya se usó o caducó, iniciaste sesión en otro espacio de trabajo, o el servidor no está configurado para Slack. Consulta [La conexión no terminó](/docs/self-hosted/slack-integration#la-conexión-no-terminó) para cada frase y qué hacer.
:::

:::details Un botón o un comando dice que mi cuenta de Slack no está conectada
Pulsa **Connect Slack account** en esa respuesta para conectarla en un solo paso, o vincúlala en **Ajustes de usuario** > **Espacio de trabajo** > **Slack** con **Connect my account with Slack**. Si ya no eres miembro del proyecto, OneUptime lo dice en su lugar, y no actúa en nada por ti.
:::

:::details OneUptime no responde a una respuesta en un hilo
Una respuesta sin mención solo se contesta en tu propia conversación con OneUptime AI: el hilo que queda debajo de una pregunta que le hiciste en un canal. En cualquier otro hilo, como el que queda debajo del mensaje de un incidente, menciona a OneUptime con @. Si tu cuenta de Slack no está conectada, OneUptime te pide que la conectes una vez en cada conversación, no en cada mensaje: pulsa **Connect Slack account** en ese mensaje, o vincúlala en **Ajustes de usuario** > **Espacio de trabajo** > **Slack**. Consulta [Preguntar a OneUptime AI desde Slack](#preguntar-a-oneuptime-ai-desde-slack).
:::

:::details Las notificaciones llegan, pero los botones y los comandos no hacen nada
En un servidor autoalojado, Slack debe poder llegar a OneUptime para los botones, los formularios y los comandos; las notificaciones solo necesitan acceso saliente. Consulta [Acceso de red para despliegues autoalojados](/docs/self-hosted/slack-integration#acceso-de-red-para-despliegues-autoalojados).
:::

## Próximos pasos

:::cards
- [Microsoft Teams](/docs/workspace-connections/microsoft-teams): Las mismas notificaciones y acciones en Microsoft Teams.
- [Videollamadas](/docs/workspace-connections/video-calls): Da a cada incidente una llamada, publicada con sus novedades.
- [Integración con Slack](/docs/self-hosted/slack-integration): Configurar la app de Slack en un servidor autoalojado.
- [Declarar un incidente](/docs/incidents/declaring-incidents): Todas las formas en que empieza un incidente, y lo que se ejecuta entonces.
:::
